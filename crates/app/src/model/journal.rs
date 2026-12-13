//! The model's side of the session log: notes about what the app decided, for troubleshooting.
//!
//! The journal only observes. It is handed shared references to things that have already
//! happened (an input, an intent on its way to the controller, an effect that came out of it,
//! the facts after an input) and turns them into [`Record`]s. It holds no controller, no link
//! and no command queue, and nothing in the model reads it back: [`Journal::take`] is its only
//! way out, and the driver calls it.
//!
//! It is inert unless the feature `run-log` and the setting "Record session logs" are both on:
//! then nothing is collected and nothing is kept.
//!
//! No clock: the driver stamps the notes. No Bluetooth address or device id is ever written:
//! devices are named by kind and advertised name, and every free text goes through
//! [`fennecpace_scan::runlog::scrub`].
//!
//! What cannot be seen from here, and is therefore not in the log as a note: the single ramp
//! steps (they show as writes and as `target` records), what the write gate answered to each
//! request (only its state and the refusals that surface), and which write a failed command
//! belonged to (`command_failed` has no `id`; the write before it is the one).

use std::time::Duration;

use fennecpace_core::control::belt::{
    BeltCommand, Effect, Intent, ProductMode, ReconnectOffer, StopState, TargetView,
};
use fennecpace_core::features::Feature;
use fennecpace_core::safety::caps::Adjustment;
use fennecpace_core::safety::link::GateState;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::engine::{Engine, StepInfo};
use fennecpace_core::workout::model::StepEnd;
use fennecpace_core::workout::target::TargetSpeed;
use fennecpace_ftms::session::{Capabilities, CommandOutcome, ControlState, RangeReport};
use fennecpace_scan::runlog::{
    Axis, CommandFailed, Context, ControlSettings, DeviceInfo, DeviceKind, Gap, Gate, HrSource,
    Intent as IntentRecord, IntentSource, Link, LinkEvent, MachineInfo, Note, RangeRaw, Record,
    Refused, Resolved, Run, RunEvent, RunKind, RunSetup, Sample, Step, Stop, Target, WorkoutInfo,
    WorkoutStep, scrub,
};

use super::types::{Input, ScanFailure};

/// Most notes kept between two [`Journal::take`]s. More are dropped and counted, so a model
/// nobody drains cannot grow without bound.
pub const MAX_NOTES: usize = 4096;

/// Most workout steps listed in a `context` record.
pub const MAX_CONTEXT_STEPS: usize = 200;

/// Time between two `sample` records.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(1);

/// A run as the journal sees it after an input.
#[derive(Debug, Clone, Copy)]
pub struct RunFacts<'a> {
    /// Free run, workout or the check's control test.
    pub kind: RunKind,
    /// The workout's name and engine, for a workout run.
    pub workout: Option<(&'a str, &'a Engine)>,
    /// The start sheet was confirmed (always `true` for a free run).
    pub confirmed: bool,
    /// Stop was asked for.
    pub stopping: bool,
    /// The workout ran to its end.
    pub completed: bool,
}

/// What the journal looks at after every input. Plain copies and shared references.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    /// State of the reconnect gate.
    pub gate: GateState,
    /// Where a Stop stands.
    pub stop: StopState,
    /// A latched Stop ran out of time.
    pub stop_expired: bool,
    /// The treadmill link is up.
    pub link_up: bool,
    /// The link is up, the session ready and the gate open.
    pub link_ok: bool,
    /// The link is lost: the reconnect attempt that comes next and the wait before it.
    pub lost: Option<(u32, Duration)>,
    /// The settings that shape control, raw.
    pub cap_speed: u16,
    /// Incline cap, 0.1 %.
    pub cap_incline: i16,
    /// Ramp rate in force, 0.01 km/h per second.
    pub ramp_rate: u16,
    /// Speed the gentle stop slows to, 0.01 km/h; 0 when it is off.
    pub gentle_stop: u16,
    /// Imperial display units.
    pub imperial: bool,
    /// One bit per entry of [`Feature::ALL`] that is on.
    pub flags: u32,
    /// What the connected machine reported.
    pub capabilities: Option<Capabilities>,
    /// The app's mode for the machine.
    pub mode: Option<ProductMode>,
    /// Control permission.
    pub control: ControlState,
    /// The machine's speed increment, for the workout's step list.
    pub speed_increment: Speed,
    /// The open run.
    pub run: Option<RunFacts<'a>>,
    /// Measured speed, 0.01 km/h.
    pub speed: Option<u16>,
    /// Measured incline, 0.1 %.
    pub incline: Option<i16>,
    /// Heart rate as shown.
    pub heart_rate: Option<u16>,
    /// Whether the shown heart rate comes from a separate sensor.
    pub heart_rate_from_sensor: bool,
    /// The phase in one word.
    pub phase: &'static str,
    /// The run timers run.
    pub timers_running: bool,
}

/// What decides whether a new `context` record is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContextKey {
    cap_speed: u16,
    cap_incline: i16,
    ramp_rate: u16,
    gentle_stop: u16,
    imperial: bool,
    flags: u32,
    capabilities: Option<Capabilities>,
    mode: Option<ProductMode>,
    control: ControlState,
    run: u64,
}

/// The run the journal saw last.
#[derive(Debug, Clone, Copy)]
struct SeenRun {
    kind: RunKind,
    confirmed: bool,
    stopping: bool,
    completed: bool,
    link_ok: bool,
}

/// Collects the notes. See the [module documentation](self).
#[derive(Debug)]
pub struct Journal {
    on: bool,
    notes: Vec<Record>,
    /// Notes dropped because nobody took them.
    dropped: u64,
    /// Who is asking, for the intents that follow.
    source: IntentSource,
    /// Who asked for the last Stop.
    stop_source: IntentSource,
    targets: TargetView,
    gate: Option<GateState>,
    /// The reconnect attempt the journal saw waiting last.
    lost: Option<u32>,
    stop: Option<(StopState, bool)>,
    run: Option<SeenRun>,
    /// Counts the runs, so each start writes a context.
    runs: u64,
    run_setup: Option<RunSetup>,
    context: Option<ContextKey>,
    since_sample: Duration,
    /// Name of the sensor being connected, for its link events.
    sensor: Option<String>,
}

impl Default for Journal {
    fn default() -> Self {
        Self {
            on: false,
            notes: Vec::new(),
            dropped: 0,
            source: IntentSource::User,
            stop_source: IntentSource::User,
            targets: TargetView::default(),
            gate: None,
            lost: None,
            stop: None,
            run: None,
            runs: 0,
            run_setup: None,
            context: None,
            since_sample: Duration::ZERO,
            sensor: None,
        }
    }
}

impl Journal {
    /// Whether notes are collected.
    #[must_use]
    pub const fn is_on(&self) -> bool {
        self.on
    }

    /// The notes since the last call, oldest first. Empty while the journal is off.
    pub fn take(&mut self) -> Vec<Record> {
        std::mem::take(&mut self.notes)
    }

    /// Called first for every input: switches the journal to `on`, sets who asks (the user
    /// for a UI intent, the app otherwise) and notes what the input itself says about scans
    /// and connections.
    pub fn begin(&mut self, on: &bool, input: &Input) {
        if *on != self.on {
            // Either way a clean slate: nothing of an earlier recording carries over, and
            // the first observation writes the context again.
            let sensor = self.sensor.take();
            *self = Self {
                on: *on,
                sensor,
                ..Self::default()
            };
        }
        self.source = if matches!(input, Input::Ui(_)) {
            IntentSource::User
        } else {
            IntentSource::App
        };
        if !self.on {
            return;
        }
        match input {
            Input::Tick { elapsed, .. } => {
                self.since_sample = self.since_sample.saturating_add(*elapsed);
            }
            Input::ConnectFailed(reason) => self.push(Record::Link(Link {
                error: Some(scrub(reason)),
                ..Link::event(LinkEvent::ConnectFailed)
            })),
            Input::ScanResult(found) => self.push(Record::Link(Link {
                count: Some(u32::try_from(found.len()).unwrap_or(u32::MAX)),
                ..Link::event(LinkEvent::ScanResult)
            })),
            Input::ScanFailed(failure) => {
                let error = match failure {
                    ScanFailure::NoAdapter => "no adapter".to_owned(),
                    ScanFailure::Unavailable(reason) => scrub(reason),
                };
                self.push(Record::Link(Link {
                    count: Some(0),
                    error: Some(error),
                    ..Link::event(LinkEvent::ScanResult)
                }));
            }
            Input::SensorUp => self.sensor_link(LinkEvent::Connected, None),
            Input::SensorConnectFailed(reason) => {
                self.sensor_link(LinkEvent::ConnectFailed, Some(scrub(reason)));
            }
            Input::SensorDown => self.sensor_link(LinkEvent::Lost, None),
            Input::CheckFailed(reason) => self.push(Record::Note(Note {
                text: format!("check failed: {}", scrub(reason)),
            })),
            _ => {}
        }
    }

    /// Sets who asks for the intents that follow and returns who asked before, to restore.
    pub fn scope(&mut self, source: &IntentSource) -> IntentSource {
        std::mem::replace(&mut self.source, *source)
    }

    /// An intent on its way to the controller, before any clamp.
    pub fn intent(&mut self, intent: &Intent) {
        if !self.on {
            return;
        }
        let (name, value_raw) = super::intent_note(intent);
        if name == "stop" || name == "stop_now" {
            self.stop_source = self.source;
        }
        self.push(Record::Intent(IntentRecord {
            source: self.source,
            intent: name.to_owned(),
            value_raw,
        }));
    }

    /// An effect that came out of the controller. GATT work and Treadmill Data are left to
    /// the driver, which logs them raw.
    pub fn effect(&mut self, effect: &Effect) {
        if !self.on {
            return;
        }
        match effect {
            Effect::Gatt(_) | Effect::Data(_) => {}
            Effect::Connected { control, mode, .. } => self.push(Record::Link(Link {
                detail: Some(format!("mode {mode:?}, control {control:?}")),
                ..Link::event(LinkEvent::Connected)
            })),
            Effect::Unusable(failure) => self.push(Record::Link(Link {
                error: Some(format!("unusable: {failure:?}")),
                ..Link::event(LinkEvent::ConnectFailed)
            })),
            Effect::LinkLost { would_resume } => self.push(Record::Link(Link {
                detail: Some(format!(
                    "would resume speed {:?}, incline {:?}",
                    would_resume.speed.map(Speed::centi_kmh),
                    would_resume.incline.map(|i| i.deci_percent()),
                )),
                ..Link::event(LinkEvent::Lost)
            })),
            Effect::ConfirmReconnect(offer) => self.push(Record::Link(Link {
                detail: Some(format!(
                    "offer speed {:?}, incline {:?}, level the deck {:?}",
                    offer.speed.map(|s| s.target.centi_kmh()),
                    offer.incline.map(|i| i.target.deci_percent()),
                    offer.level.map(Incline::deci_percent),
                )),
                ..Link::event(LinkEvent::ConfirmOffer)
            })),
            Effect::MachineChanged(change) => self.push(Record::Link(Link {
                detail: Some(format!("{change:?}")),
                ..Link::event(LinkEvent::MachineChanged)
            })),
            Effect::ControlChanged(control) => self.push(Record::Link(Link {
                detail: Some(format!("{control:?}")),
                ..Link::event(LinkEvent::ControlChanged)
            })),
            Effect::Mode(mode) => self.push(Record::Link(Link {
                detail: Some(format!("{mode:?}")),
                ..Link::event(LinkEvent::Mode)
            })),
            Effect::Target(view) => self.targets(view),
            Effect::SpeedResolved(resolved) => self.push(Record::Resolved(Resolved {
                axis: Axis::Speed,
                requested_raw: i32::from(resolved.requested.centi_kmh()),
                target_raw: i32::from(resolved.target.centi_kmh()),
                adjustment: adjustment_name(resolved.adjustment).to_owned(),
            })),
            Effect::InclineResolved(resolved) => self.push(Record::Resolved(Resolved {
                axis: Axis::Incline,
                requested_raw: i32::from(resolved.requested.deci_percent()),
                target_raw: i32::from(resolved.target.deci_percent()),
                adjustment: adjustment_name(resolved.adjustment).to_owned(),
            })),
            Effect::NotWritten { intent, reason } => {
                let (name, value_raw) = super::intent_note(intent);
                self.push(Record::Refused(Refused {
                    reason: format!("{reason:?}"),
                    intent: Some(name.to_owned()),
                    value_raw,
                }));
            }
            Effect::CommandFailed { command, outcome } => self.command_failed(command, outcome),
            Effect::WaitingForBelt => self.note("a speed goal waits: the belt is not running"),
            Effect::Stopped => self.push(Record::Stop(Stop {
                cause: "machine".to_owned(),
                kind: "confirmed".to_owned(),
            })),
            Effect::StopOnConsole => self.push(Record::Stop(Stop {
                cause: source_name(self.stop_source).to_owned(),
                kind: "on_console".to_owned(),
            })),
            Effect::StartOnConsole => self.note("the user is asked to start on the console"),
            Effect::PauseHoldsTimerOnly => self.note("the pause holds the plan timer only"),
            Effect::PlanTimer(timer) => self.note(&format!("plan timer: {timer:?}")),
            Effect::LevelFailed { incline, outcome } => self.note(&format!(
                "deck not set level after the stop: incline {} not confirmed ({outcome:?})",
                incline.deci_percent(),
            )),
        }
    }

    /// The user answered a reconnect sheet. Noted if `offer` was to set the deck level after
    /// a Stop held during a link loss: which of the two answers it was. The answer itself
    /// follows as the `confirm_reconnect` intent, like every answer to the reconnect sheet.
    pub fn level_answered(&mut self, offer: &ReconnectOffer, answer: &Intent) {
        if let (true, Some(level), Intent::ConfirmReconnect { resume }) =
            (self.on, offer.level, answer)
        {
            self.note(&format!(
                "deck after the held stop: {} (incline {})",
                if *resume {
                    "level the deck"
                } else {
                    "leave the deck as it is"
                },
                level.deci_percent(),
            ));
        }
    }

    /// A scan started.
    pub fn scan_started(&mut self) {
        if self.on {
            self.push(Record::Link(Link::event(LinkEvent::ScanStarted)));
        }
    }

    /// A connect of this treadmill started; `attempt` 0 is the user's, above 0 a reconnect.
    pub fn connecting(&mut self, device: &DeviceInfo, attempt: &u32) {
        if !self.on {
            return;
        }
        self.push(Record::Link(Link {
            device: Some(clean(device)),
            detail: (*attempt > 0).then(|| format!("reconnect attempt {attempt}")),
            ..Link::event(LinkEvent::Connecting)
        }));
    }

    /// The user cancelled the connect of this treadmill; `attempt` 0 was the user's own
    /// connect, above 0 a reconnect (outside a run).
    pub fn cancelled(&mut self, device: &DeviceInfo, attempt: &u32) {
        if !self.on {
            return;
        }
        self.push(Record::Link(Link {
            device: Some(clean(device)),
            detail: Some(cancel_detail(*attempt)),
            ..Link::event(LinkEvent::Cancelled)
        }));
    }

    /// The user cancelled the connect of the heart-rate sensor.
    pub fn sensor_cancelled(&mut self, attempt: &u32) {
        if !self.on {
            return;
        }
        let device = DeviceInfo {
            kind: DeviceKind::HeartRateSensor,
            name: self.sensor.clone(),
            simulated: false,
        };
        self.push(Record::Link(Link {
            device: Some(device),
            detail: Some(cancel_detail(*attempt)),
            ..Link::event(LinkEvent::Cancelled)
        }));
    }

    /// The app closes the treadmill link.
    pub fn closing(&mut self) {
        if self.on {
            self.note("the app closes the treadmill link");
        }
    }

    /// A connect of the heart-rate sensor with this name started. The name is kept for the
    /// sensor's later link events, recorded or not.
    pub fn sensor_connecting(&mut self, name: &str) {
        self.sensor = Some(scrub(name));
        if self.on {
            self.sensor_link(LinkEvent::Connecting, None);
        }
    }

    /// The foot pod ("Send speed to a watch") changed: started, stopped, or what the platform
    /// reported. Never a device's name or address: the platform reports none.
    pub fn foot_pod(&mut self, what: &str) {
        if self.on {
            self.note(&format!("foot pod: {}", scrub(what)));
        }
    }

    /// A workout step began.
    pub fn step(&mut self, info: &StepInfo) {
        if !self.on {
            return;
        }
        self.push(Record::Step(Step {
            index: u32::try_from(info.index).unwrap_or(u32::MAX),
            of: None,
            speed_raw: match info.speed {
                TargetSpeed::Speed { speed, .. } => Some(speed.centi_kmh()),
                _ => None,
            },
            incline_raw: info.incline.map(|i| i.deci_percent()),
            duration_s: match info.end {
                StepEnd::Time(time) => Some(u32::try_from(time.as_secs()).unwrap_or(u32::MAX)),
                StepEnd::Distance(_) | StepEnd::Open => None,
            },
        }));
    }

    /// Called after every input with the facts as they are now: notes what changed (context,
    /// run start and end, gate, stop) and, once a second while a treadmill is linked or a run
    /// is open, a sample.
    pub fn observe(&mut self, facts: &Facts<'_>) {
        if !self.on {
            return;
        }
        self.observe_run(facts);
        let key = ContextKey {
            cap_speed: facts.cap_speed,
            cap_incline: facts.cap_incline,
            ramp_rate: facts.ramp_rate,
            gentle_stop: facts.gentle_stop,
            imperial: facts.imperial,
            flags: facts.flags,
            capabilities: facts.capabilities,
            mode: facts.mode,
            control: facts.control,
            run: self.runs,
        };
        if self.context != Some(key) {
            self.context = Some(key);
            let context = self.context_record(facts);
            self.push(Record::Context(context));
        }
        if self.gate != Some(facts.gate) {
            self.gate = Some(facts.gate);
            self.push(Record::Gate(Gate {
                state: match facts.gate {
                    GateState::Down => "down",
                    GateState::AwaitingConfirmation => "awaiting_confirmation",
                    GateState::Open => "open",
                }
                .to_owned(),
                detail: None,
            }));
        }
        let attempt = facts.lost.map(|(attempt, _)| attempt);
        if self.lost != attempt {
            self.lost = attempt;
            if let Some((attempt, wait)) = facts.lost {
                self.push(Record::Link(Link {
                    backoff_ms: Some(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)),
                    detail: Some(format!("before reconnect attempt {attempt}")),
                    ..Link::event(LinkEvent::Backoff)
                }));
            }
        }
        let stop = (facts.stop, facts.stop_expired);
        if self.stop != Some(stop) {
            let first = self.stop.is_none();
            self.stop = Some(stop);
            // The state the log starts in is no event.
            if !(first && stop == (StopState::Idle, false)) {
                self.push(Record::Stop(Stop {
                    cause: source_name(self.stop_source).to_owned(),
                    kind: match stop {
                        (_, true) => "expired",
                        (StopState::Idle, false) => "over",
                        (StopState::Latched, false) => "latched",
                        (StopState::InProgress, false) => "in_progress",
                    }
                    .to_owned(),
                }));
            }
        }
        if self.since_sample >= SAMPLE_EVERY {
            self.since_sample = Duration::ZERO;
            if facts.link_up || facts.run.is_some() {
                self.push(Record::Sample(Sample {
                    speed_raw: facts.speed,
                    incline_raw: facts.incline,
                    hr: facts.heart_rate,
                    hr_source: facts.heart_rate.map(|_| {
                        if facts.heart_rate_from_sensor {
                            HrSource::Sensor
                        } else {
                            HrSource::Treadmill
                        }
                    }),
                    phase: facts.phase.to_owned(),
                    timers_running: facts.timers_running,
                }));
            }
        }
    }

    fn observe_run(&mut self, facts: &Facts<'_>) {
        match (self.run, facts.run) {
            (None, Some(run)) => {
                self.runs = self.runs.saturating_add(1);
                self.run_setup = Some(RunSetup {
                    kind: run.kind,
                    workout: run.workout.map(|(name, engine)| WorkoutInfo {
                        name: name.to_owned(),
                        steps: workout_steps(engine, facts.speed_increment),
                    }),
                });
                self.push(Record::Run(Run {
                    event: RunEvent::Start,
                    kind: run.kind,
                    reason: None,
                }));
            }
            (Some(last), None) => {
                self.runs = self.runs.saturating_add(1);
                self.run_setup = None;
                let reason = if !last.confirmed {
                    "cancelled"
                } else if last.completed {
                    "finished"
                } else if last.stopping {
                    "stopped"
                } else if !last.link_ok {
                    "link_lost"
                } else {
                    "ended"
                };
                self.push(Record::Run(Run {
                    event: RunEvent::End,
                    kind: last.kind,
                    reason: Some(reason.to_owned()),
                }));
            }
            (None, None) | (Some(_), Some(_)) => {}
        }
        self.run = facts.run.map(|run| SeenRun {
            kind: run.kind,
            confirmed: run.confirmed,
            stopping: run.stopping,
            completed: run.completed,
            link_ok: facts.link_ok,
        });
    }

    fn context_record(&self, facts: &Facts<'_>) -> Context {
        Context {
            settings: Some(ControlSettings {
                max_speed_raw: facts.cap_speed,
                max_incline_raw: facts.cap_incline,
                ramp_raw_per_s: facts.ramp_rate,
                gentle_stop_raw: facts.gentle_stop,
                units: if facts.imperial { "imperial" } else { "metric" }.to_owned(),
            }),
            flags: Feature::ALL
                .iter()
                .enumerate()
                .filter(|(i, _)| facts.flags & (1 << i) != 0)
                .map(|(_, f)| f.key().to_owned())
                .collect(),
            machine: facts.capabilities.map(|caps| MachineInfo {
                features_hex: caps.feature.map(|f| hex(&f.encode())),
                speed_range: match caps.speed_range {
                    RangeReport::Valid(r) => Some(RangeRaw {
                        minimum_raw: i32::from(r.minimum()),
                        maximum_raw: i32::from(r.maximum()),
                        increment_raw: i32::from(r.increment()),
                    }),
                    RangeReport::Invalid {
                        minimum,
                        maximum,
                        increment,
                    } => Some(RangeRaw {
                        minimum_raw: minimum,
                        maximum_raw: maximum,
                        increment_raw: i32::from(increment),
                    }),
                    _ => None,
                },
                incline_range: match caps.inclination_range {
                    RangeReport::Valid(r) => Some(RangeRaw {
                        minimum_raw: i32::from(r.minimum()),
                        maximum_raw: i32::from(r.maximum()),
                        increment_raw: i32::from(r.increment()),
                    }),
                    RangeReport::Invalid {
                        minimum,
                        maximum,
                        increment,
                    } => Some(RangeRaw {
                        minimum_raw: minimum,
                        maximum_raw: maximum,
                        increment_raw: i32::from(increment),
                    }),
                    _ => None,
                },
                mode: facts.mode.map(|m| format!("{m:?}")),
                control: Some(format!("{:?}", facts.control)),
            }),
            run: self.run_setup.clone(),
        }
    }

    fn targets(&mut self, view: &TargetView) {
        let before = self.targets;
        self.targets = *view;
        if (view.speed, view.speed_goal) != (before.speed, before.speed_goal)
            && let Some(speed) = view.speed
        {
            self.push(Record::Target(Target {
                axis: Axis::Speed,
                target_raw: i32::from(speed.centi_kmh()),
                goal_raw: view.speed_goal.map(|g| i32::from(g.centi_kmh())),
            }));
        }
        if (view.incline, view.incline_goal) != (before.incline, before.incline_goal)
            && let Some(incline) = view.incline
        {
            self.push(Record::Target(Target {
                axis: Axis::Incline,
                target_raw: i32::from(incline.deci_percent()),
                goal_raw: view.incline_goal.map(|g| i32::from(g.deci_percent())),
            }));
        }
    }

    fn command_failed(&mut self, command: &BeltCommand, outcome: &CommandOutcome) {
        let (request, _) = super::command_note(command);
        self.push(Record::CommandFailed(CommandFailed {
            request: request.to_owned(),
            failure: format!("{outcome:?}"),
            id: None,
        }));
    }

    fn sensor_link(&mut self, event: LinkEvent, error: Option<String>) {
        let device = DeviceInfo {
            kind: DeviceKind::HeartRateSensor,
            name: self.sensor.clone(),
            simulated: false,
        };
        self.push(Record::Link(Link {
            device: Some(device),
            error,
            ..Link::event(event)
        }));
    }

    fn note(&mut self, text: &str) {
        self.push(Record::Note(Note { text: scrub(text) }));
    }

    fn push(&mut self, record: Record) {
        if self.notes.len() >= MAX_NOTES {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        if self.dropped > 0 {
            self.notes.push(Record::Gap(Gap {
                dropped: std::mem::take(&mut self.dropped),
            }));
        }
        self.notes.push(record);
    }
}

/// The device with its name scrubbed: a name is kept, but never an address inside it.
fn clean(device: &DeviceInfo) -> DeviceInfo {
    DeviceInfo {
        kind: device.kind,
        name: device.name.as_deref().map(scrub),
        simulated: device.simulated,
    }
}

const fn source_name(source: IntentSource) -> &'static str {
    match source {
        IntentSource::User => "user",
        IntentSource::Workout => "workout_end",
        IntentSource::Check => "check",
        IntentSource::App => "app",
        IntentSource::Unknown => "unknown",
    }
}

const fn adjustment_name(adjustment: Option<Adjustment>) -> &'static str {
    match adjustment {
        None => "none",
        Some(Adjustment::UserCap) => "user_cap",
        Some(Adjustment::MachineMaximum) => "machine_maximum",
        Some(Adjustment::MachineMinimum) => "machine_minimum",
        Some(Adjustment::Increment) => "increment",
    }
}

/// The expanded step list of the workout, first [`MAX_CONTEXT_STEPS`] steps. A step without a
/// time has `duration_s` 0, one that keeps the speed `speed_raw` 0.
fn workout_steps(engine: &Engine, increment: Speed) -> Vec<WorkoutStep> {
    let offset = engine.snapshot().today_offset;
    engine
        .plan()
        .steps()
        .take(MAX_CONTEXT_STEPS)
        .map(|planned| WorkoutStep {
            duration_s: match planned.step.end {
                StepEnd::Time(time) => u32::try_from(time.as_secs()).unwrap_or(u32::MAX),
                StepEnd::Distance(_) | StepEnd::Open => 0,
            },
            speed_raw: super::workouts::target_speed(planned.step.target, offset, increment),
            incline_raw: planned.step.incline.map_or(0, |i| i.deci_percent()),
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The log line of a cancelled connect (`attempt` 0) or reconnect.
fn cancel_detail(attempt: u32) -> String {
    if attempt > 0 {
        format!("reconnect attempt {attempt} cancelled by the user")
    } else {
        "connect cancelled by the user".to_owned()
    }
}
