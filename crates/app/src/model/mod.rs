//! The app model: everything the app decides, without Slint, threads or a clock.
//!
//! [`App::handle`] takes one [`Input`] (a user intent, a transport result or notification, or
//! elapsed time) and returns the [`Command`]s for the driver to perform. [`App::view`] is the
//! plain view-state that the Slint binding copies into the globals.
//!
//! It owns the [`BeltController`] (the only source of GATT operations: every
//! [`Command::Gatt`] is an [`Effect::Gatt`] passed through unchanged), the workout [`Engine`] of
//! a running workout, the run [`Recorder`] and its [`chart`], the settings, the feature flags,
//! the workout list with its editor ([`workouts`], [`editor`]) and the toasts ([`toasts`]).
//!
//! Notices: blocking ones (a failed command: every write is acknowledged or surfaced;
//! "stop/start on the console"; an
//! unusable device) stay in the command banner until dismissed; a console change during a
//! workout opens the console sheet. Everything else is an informational toast that expires on
//! fed time (see [`toasts`]). A blocking notice removes a toast about the same thing.
//!
//! The ramp rate is fixed per belt controller. A change applies at once while no treadmill is
//! linked (the controller is rebuilt), otherwise with the controller of the next connection;
//! until then the settings show it as pending.
//!
//! How a run is timed: the run's timers (recorder, engine) run only while the belt is running,
//! the link is up with the write gate open, the user has not paused, and (in a workout) the
//! start was confirmed. The phase the UI shows follows from the same facts.
//!
//! Safety is the belt controller's job; this model adds the rules that need the run: a workout
//! feeds targets only after the start confirmation (confirm before a plan first changes the
//! belt); after a reconnect the reconnect sheet is shown during a run and only its answer opens
//! the gate (no target writes after a reconnect until the user confirms); a console change is
//! shown and the workout stops pursuing that target for the step (the machine wins); Stop is
//! passed on in every state (Stop is always available), and the run screen stays until the belt
//! has stopped.
//!
//! A Stop held while the link is down is latched by the belt controller and carried out when
//! the link is back, before the reconnect confirmation (the one exception to "no target writes after a
//! reconnect until the user confirms", see
//! [`fennecpace_core::safety::link`]). The run then ends as after any stop, and the reconnect
//! sheet is not shown for it. The latch lasts one minute. If the belt could not be reached in
//! that time the Stop is dropped and nothing is written for it; the run is ended and saved all
//! the same, and the reconnect that follows is like any other.
//!
//! # Closing the window
//!
//! The window never closes by itself during a run. [`UiIntent::CloseRequested`] with no run
//! open closes at once. During a run (free run or workout, running or paused, with or without
//! a sheet open) it opens the close sheet instead:
//!
//! - Cancel returns to the run; nothing changed.
//! - Confirm ends the run exactly as the Stop button would ([`UiIntent::Stop`]) and keeps the
//!   window open, with Stop on screen, until the stop sequence has finished: the belt stands,
//!   or the app has done all it can (ramped to the machine minimum on a machine it cannot
//!   stop). Then the run is saved and the window closes.
//! - If nothing can be sent (the link is down, or the machine takes no Stop and no speed from
//!   the app) the sheet says that the belt keeps its speed, and closing takes a second,
//!   explicit confirmation. If the link drops during the stop sequence the sheet comes back
//!   and one more confirmation closes; if the link returns first, the stop sequence and the
//!   close carry on. The window never closes silently because the link is gone.
//! - If the latched Stop of an interrupted close expires, the sheet starts over: the user
//!   asked to stop the belt, that did not happen, so they are asked again.
//! - A second close request while the stop sequence runs is ignored: it does not skip it.
//! - The wait is bounded: [`CLOSE_WAIT_MARGIN`] plus the time the configured ramp needs from
//!   the belt speed at the confirmation down to zero. After it the run is saved and the window
//!   closes with [`CloseOutcome::TimedOut`] recorded. The same happens when a Stop that could
//!   write nothing expires during the wait.
//!
//! # Check my treadmill
//!
//! The feature `machine-check` adds a read-only check of a device and, as a second step the
//! user has to ask for and confirm, a control test ([`check`]). The read-only check runs in
//! the driver on a link of its own; the app's own link to a treadmill is closed first.
//!
//! The control test is an ordinary free run that a script drives instead of the user. The
//! script lives in [`check`] and can only wish for things ([`check::Ask`]); `App::ask_belt`
//! turns each wish into the belt controller intent that the run screen's own controls send
//! (`Intent::Start`, `Intent::SetSpeed`, `Intent::SetIncline`), and its Stop is
//! `App::stop`, the Stop button's. So caps, ramp, the write gate, the reconnect rule and
//! the latched Stop apply to the test exactly as to a run, Stop works at every moment, and
//! closing the window during the test goes through the close sheet. The test's run is not
//! saved to the history.
//!
//! [`App::close_outcome`] records how the window came to close. A kill by the operating system
//! cannot be intercepted: the belt then keeps whatever the console says.

pub mod chart;
pub mod check;
pub mod editor;
pub mod fields;
pub mod history;
mod present;
pub mod sensor;
pub mod settings;
pub mod text;
pub mod toasts;
pub mod types;
pub mod view;
pub mod workouts;
pub mod zones;

#[cfg(test)]
mod tests;

use std::time::Duration;

use fennecpace_core::control::belt::{
    BeltCommand, BeltController, Effect, Input as BeltInput, Intent, ReconnectOffer, StopState,
    TargetView,
};
use fennecpace_core::control::follow::MachineChange;
use fennecpace_core::control::targets::RampRate;
use fennecpace_core::cues::{Cue, CueInput, CueTracker};
use fennecpace_core::features::{Feature, FeatureFlags};
use fennecpace_core::safety::caps::Adjustment;
use fennecpace_core::safety::link::{GateState, ReconnectBackoff};
use fennecpace_core::session::{LapTrigger, Reading, Recorder, RunId, UnixMillis};
use fennecpace_core::units::{Distance, Incline, Speed};
use fennecpace_core::workout::engine::{
    CommandError, ConsoleChange, Engine, EngineConfig, Event as EngineEvent, FinishReason,
    Phase as EnginePhase, RampLead, TickInput,
};
use fennecpace_core::workout::model::{StepRef, Workout};
use fennecpace_core::workout::target::{PaceTable, TodayOffset};
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::codec::treadmill_data::TreadmillData;
use fennecpace_ftms::session::{
    Capabilities, Characteristic, CommandOutcome, ControlState, Event, RangeReport, SessionState,
};

use self::chart::Chart;
use self::check::{Ask, Belt, BeltEvent, Bounds, Check, Kind, Plan, Wish};
use self::history::{History, SavedRun};
use self::sensor::{HrSensor, SensorId};
use self::settings::{
    CAP_INCLINE_RANGE, CAP_SPEED_RANGE, RAMP_RATE_RANGE, Settings, step_i16, step_u16,
};
use self::text::Notice;
use self::toasts::{Axis, ToastKey, Toasts};
pub use self::types::{
    AutoLapChoice, Command, Density, DeviceId, Found, FoundKind, GattResult, Input, ScanFailure,
    SettingKey, SimOp, SimSnapshot, UiIntent, Units, Volume,
};
use self::view::{LapFlash, NavRequest, Page, ToastTone};
use self::workouts::{Catalogue, PREVIEW_INCREMENT};

/// Treadmill Data older than this counts as not live.
pub const DATA_STALE_AFTER: Duration = Duration::from_secs(5);

/// Largest today offset accepted, s/km either way.
pub const MAX_TODAY_OFFSET: i16 = 300;

/// The fixed part of the longest wait for the stop sequence of a confirmed close. The time the
/// configured ramp needs from the belt speed at the confirmation down to zero is added to it.
///
/// It covers what the stop sequence can wait for besides the ramp: the belt settling at
/// walking pace (10 s), an unanswered Stop (5 s) and an unanswered ramp step (5 s), with room
/// to spare. The sequence ends by itself well inside it; the limit is there so that the window
/// cannot stay open for ever.
pub const CLOSE_WAIT_MARGIN: Duration = Duration::from_secs(60);

/// How the window came to close. See [`App::close_outcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloseOutcome {
    /// No run was open.
    NoRun,
    /// The run was ended and the stop sequence finished: the machine confirmed the stop or
    /// reports the belt standing.
    BeltStopped,
    /// The app cannot stop this machine. The belt was slowed as far as the app can; the user
    /// was told to stop it on the console.
    SlowedOnly,
    /// The stop sequence did not finish within the wait. The belt may still be moving.
    TimedOut,
    /// Nothing could be sent and the user confirmed twice. The belt keeps its speed.
    NothingSent,
}

/// Where a close request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closing {
    /// Nobody asked.
    No,
    /// The close sheet is open. `acknowledged`: the user confirmed once while nothing could be
    /// sent; one more confirmation closes.
    Asking { acknowledged: bool },
    /// Confirmed: the stop sequence runs, the window closes after it or after `limit`.
    Stopping { waited: Duration, limit: Duration },
    /// Confirmed, but the stop sequence was cut off: nothing can be sent any more. The sheet
    /// is open again and one more confirmation closes. If the belt can be reached again the
    /// stop sequence, and the wait for it, carry on.
    Interrupted,
    /// The window may close.
    Done(CloseOutcome),
}

/// Where the treadmill link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// No device wanted.
    Idle,
    /// A connect is under way. `attempt` 0 is the user's connect, above 0 a reconnect.
    Connecting { attempt: u32 },
    /// Connected (the FTMS session may still be setting up).
    Up,
    /// The link dropped; the next attempt is due in `retry_in`.
    Lost { retry_in: Duration, attempt: u32 },
}

/// What a running workout adds to a run.
#[derive(Debug)]
struct WorkoutRun {
    workout: Workout,
    engine: Engine,
    /// The user confirmed the start sheet (safety rule: confirm before a plan first changes the
    /// belt). Before that no target is fed.
    confirmed: bool,
    /// The step targets last handed to the belt controller, so each is requested once.
    sent_speed: Option<Speed>,
    sent_incline: Option<Incline>,
}

impl WorkoutRun {
    /// The step stops pursuing its target for `axis` (the console changed it, or the user kept
    /// the belt as it is after a reconnect).
    fn console_override(&mut self, axis: Axis) {
        let change = match axis {
            Axis::Speed => ConsoleChange::Speed,
            Axis::Incline => ConsoleChange::Incline,
        };
        // Refused only before the start and after the end (`WrongPhase`): then no step target
        // is pursued, so there is nothing to give up.
        if let Err(error) = self.engine.console_override(change) {
            debug_assert!(matches!(error, CommandError::WrongPhase(_)), "{error}");
        }
    }
}

/// The console changed a target during the run (safety rule: the machine wins, the app does not
/// fight).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConsoleNotice {
    axis: Axis,
    console_value: i32,
    plan_value: i32,
}

/// A run in progress.
#[derive(Debug)]
struct RunState {
    workout: Option<WorkoutRun>,
    recorder: Recorder,
    /// Paused by the user (from the controller's plan timer effects).
    held_by_user: bool,
    /// Stop was asked for; the run ends once the belt has stopped.
    stopping: bool,
    /// The machine confirmed a stop since `stopping` was set.
    stop_confirmed: bool,
    flash: LapFlash,
    console: Option<ConsoleNotice>,
    /// Time without a usable link during the run.
    link_lost: Duration,
    /// The timers ran in the previous settle, to notice when they start again.
    timers_running: bool,
    /// Measured values over the active time, and lap and step markers.
    chart: Chart,
    /// Countdown, step and speed cues for the screen and the sound.
    cues: CueTracker,
    /// Fed time not yet handed to the cue tracker.
    cue_elapsed: Duration,
}

/// The app model. See the [module documentation](self).
#[derive(Debug)]
pub struct App {
    settings: Settings,
    /// Features switched on by the environment override; never persisted.
    env_flags: FeatureFlags,
    belt: BeltController,
    device: Option<DeviceId>,
    link: Link,
    /// The last connect of this device failed.
    failed: Option<DeviceId>,
    backoff: ReconnectBackoff,
    scanning: bool,
    scan_message: String,
    found: Vec<Found>,
    capabilities: Option<Capabilities>,
    /// Start/stop support learned from the machine's answers.
    start_stop: view::Support,
    offer: Option<ReconnectOffer>,
    targets: TargetView,
    last_data: Option<TreadmillData>,
    since_data: Option<Duration>,
    run: Option<RunState>,
    /// The blocking notice of the command banner.
    notice: Option<Notice>,
    toasts: Toasts,
    catalogue: Catalogue,
    history: History,
    sim: Option<SimSnapshot>,
    /// The separate heart-rate sensor. Display and recording only: it never reaches `belt`.
    sensor: HrSensor,
    /// The stored sensor was looked for at start-up.
    sensor_restored: bool,
    /// Fault state of the simulated sensor as set from the console panel: (contact, in range).
    sim_sensor_faults: (bool, bool),
    nav: NavRequest,
    now: UnixMillis,
    runs_saved: u64,
    closing: Closing,
    /// "Check my treadmill": the read-only check and the script of its control test. It
    /// never holds the belt controller; see [`check`].
    check: Check,
    out: Vec<Command>,
}

impl App {
    /// A model with these settings. `env_features` is the value of
    /// [`fennecpace_core::features::ENV_VAR`], if set: it switches features on for this session
    /// only.
    #[must_use]
    pub fn new(settings: Settings, env_features: Option<&str>) -> Self {
        let settings = settings.sanitized();
        let mut env_flags = FeatureFlags::default();
        if let Some(value) = env_features {
            let _unknown = env_flags.apply_env_override(value);
        }
        let belt = BeltController::new(settings.control_config(), settings.caps());
        Self {
            settings,
            env_flags,
            belt,
            device: None,
            link: Link::Idle,
            failed: None,
            backoff: ReconnectBackoff::default(),
            scanning: false,
            scan_message: String::new(),
            found: Vec::new(),
            capabilities: None,
            start_stop: view::Support::Unknown,
            offer: None,
            targets: TargetView::default(),
            last_data: None,
            since_data: None,
            run: None,
            notice: None,
            toasts: Toasts::default(),
            catalogue: Catalogue::new(),
            history: History::default(),
            sim: None,
            sensor: HrSensor::default(),
            sensor_restored: false,
            sim_sensor_faults: (true, true),
            nav: NavRequest::default(),
            now: UnixMillis(0),
            runs_saved: 0,
            closing: Closing::No,
            check: Check::default(),
            out: Vec::new(),
        }
    }

    /// The same model with the user's saved workouts (from `workouts.json`) in front of the
    /// templates; the first is selected.
    #[must_use]
    pub fn with_workouts(mut self, saved: Vec<Workout>) -> Self {
        self.catalogue = std::mem::take(&mut self.catalogue).with_saved(saved);
        self
    }

    /// The workout list.
    #[must_use]
    pub const fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    /// The settings in force.
    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The belt controller, for inspection.
    #[must_use]
    pub const fn belt(&self) -> &BeltController {
        &self.belt
    }

    /// The saved runs of this session.
    #[must_use]
    pub const fn history(&self) -> &History {
        &self.history
    }

    /// Whether a feature is on, stored or by the environment.
    #[must_use]
    pub fn feature(&self, feature: Feature) -> bool {
        self.settings.flags().is_enabled(feature) || self.env_flags.is_switched_on(feature)
    }

    /// How the window came to close, once it may: `None` while it has to stay open. The final
    /// state of a close during a run is recorded here.
    #[must_use]
    pub const fn close_outcome(&self) -> Option<CloseOutcome> {
        match self.closing {
            Closing::Done(outcome) => Some(outcome),
            Closing::No
            | Closing::Asking { .. }
            | Closing::Stopping { .. }
            | Closing::Interrupted => None,
        }
    }

    /// Takes one input and returns what the driver must do, in order.
    pub fn handle(&mut self, input: Input) -> Vec<Command> {
        match input {
            Input::Ui(intent) => self.intent(intent),
            Input::Tick { elapsed, now } => self.tick(elapsed, now),
            Input::LinkUp => self.link_up(),
            Input::ConnectFailed(reason) => self.connect_failed(&reason),
            Input::LinkDown => self.link_down(),
            Input::Gatt(result) => self.gatt(&result),
            Input::Notification {
                characteristic,
                value,
            } => {
                self.check.packet(characteristic, &value);
                if let Some(characteristic) = Characteristic::from_uuid(characteristic) {
                    self.feed(BeltInput::Session(Event::Notification {
                        characteristic,
                        value: &value,
                    }));
                }
            }
            Input::ScanResult(found) => {
                self.scanning = false;
                self.scan_message.clear();
                self.found = found;
                self.reconnect_stored_sensor();
            }
            Input::ScanFailed(failure) => {
                self.scanning = false;
                self.found.clear();
                self.scan_message = match failure {
                    ScanFailure::NoAdapter => {
                        "Bluetooth is off or this computer has no Bluetooth adapter.".to_owned()
                    }
                    ScanFailure::Unavailable(reason) => {
                        format!("Bluetooth is not available: {reason}")
                    }
                };
            }
            Input::Sim(snapshot) => self.sim = Some(snapshot),
            Input::SensorUp => self.sensor.up(&mut self.out),
            Input::SensorConnectFailed(reason) => {
                if self.sensor.connect_failed() {
                    self.toasts.push(
                        ToastKey::SensorConnectFailed,
                        "Could not connect the heart-rate sensor",
                        &reason,
                        ToastTone::Warning,
                    );
                }
            }
            Input::SensorDown => {
                if self.sensor.down() {
                    self.toasts.push(
                        ToastKey::SensorConnectFailed,
                        "Could not connect the heart-rate sensor",
                        "the link closed while connecting",
                        ToastTone::Warning,
                    );
                }
            }
            Input::SensorMeasurement(value) => self.sensor.measurement(&value),
            Input::SensorLocation(value) => self.sensor.location(&value),
            Input::CheckStage(stage) => self.check.stage(stage),
            Input::CheckDone(done) => self.check.done(*done),
            Input::CheckFailed(reason) => self.check.failed(reason),
            Input::Exported(result) => self.check.exported(result),
        }
        self.settle();
        std::mem::take(&mut self.out)
    }

    // --- belt controller ------------------------------------------------------------------

    /// Passes one input to the belt controller and acts on its effects.
    fn feed(&mut self, input: BeltInput<'_>) {
        let effects = self.belt.handle(input);
        for effect in effects {
            self.effect(effect);
        }
    }

    fn intent_to_belt(&mut self, intent: Intent) {
        self.feed(BeltInput::Intent(intent));
    }

    fn effect(&mut self, effect: Effect) {
        match effect {
            Effect::Gatt(action) => self.out.push(Command::Gatt(action)),
            Effect::Connected { capabilities, .. } => {
                self.capabilities = Some(capabilities);
                self.backoff.reset();
                self.failed = None;
                self.fit_caps_to_machine(&capabilities);
            }
            Effect::Unusable(_) => {
                self.failed = self.device.clone();
                self.block(
                    Notice {
                        title: "Not a usable treadmill".to_owned(),
                        message: "The device sends no treadmill data.".to_owned(),
                    },
                    &[ToastKey::ConnectFailed],
                );
                self.link = Link::Idle;
                self.out.push(Command::Disconnect);
            }
            Effect::LinkLost { .. } => {
                // The reconnect confirmation proposes the current step's speed, never a led one.
                if let Some(w) = self.run.as_mut().and_then(|r| r.workout.as_mut()) {
                    w.engine.cancel_lead();
                }
            }
            Effect::ConfirmReconnect(offer) => self.offer = Some(offer),
            Effect::Data(data) => {
                self.last_data = Some(data);
                self.since_data = Some(Duration::ZERO);
            }
            Effect::MachineChanged(change) => self.machine_changed(change),
            Effect::ControlChanged(_) | Effect::Mode(_) | Effect::WaitingForBelt => {}
            Effect::Target(view) => self.targets = view,
            Effect::SpeedResolved(resolved) => {
                self.check.belt_event(&BeltEvent::Resolved {
                    kind: Kind::Speed,
                    sent: i32::from(resolved.target.centi_kmh()),
                });
                let units = self.settings.units;
                self.target_resolved(
                    Axis::Speed,
                    &fields::speed_label(resolved.requested, units),
                    &fields::speed_label(resolved.target.speed(), units),
                    resolved.adjustment,
                );
            }
            Effect::InclineResolved(resolved) => {
                self.check.belt_event(&BeltEvent::Resolved {
                    kind: Kind::Incline,
                    sent: i32::from(resolved.target.deci_percent()),
                });
                self.target_resolved(
                    Axis::Incline,
                    &fields::incline_label(resolved.requested),
                    &fields::incline_label(resolved.target.incline()),
                    resolved.adjustment,
                );
            }
            Effect::NotWritten { intent, reason } => {
                let axis = if matches!(intent, Intent::SetIncline(_)) {
                    Axis::Incline
                } else {
                    Axis::Speed
                };
                let notice = text::refused(axis, reason);
                let kind = match intent {
                    Intent::SetSpeed(_) => Some(Kind::Speed),
                    Intent::SetIncline(_) => Some(Kind::Incline),
                    Intent::Start => Some(Kind::Start),
                    _ => None,
                };
                if let Some(kind) = kind {
                    self.check.belt_event(&BeltEvent::NotSent {
                        kind,
                        why: notice.as_ref().map_or_else(
                            || "The link was not ready.".to_owned(),
                            |n| n.message.clone(),
                        ),
                    });
                }
                if let Some(notice) = notice {
                    self.toast(ToastKey::Refused(axis), &notice, ToastTone::Warning);
                }
            }
            Effect::CommandFailed { command, outcome } => self.command_failed(command, outcome),
            Effect::Stopped => {
                self.check.belt_event(&BeltEvent::Stopped);
                self.start_stop = view::Support::Yes;
                if let Some(run) = &mut self.run
                    && run.stopping
                {
                    run.stop_confirmed = true;
                }
            }
            Effect::StopOnConsole => {
                self.check.belt_event(&BeltEvent::StopOnConsole);
                self.block(text::stop_on_console(), &[]);
            }
            Effect::StartOnConsole => {
                self.check.belt_event(&BeltEvent::StartOnConsole);
                self.block(text::start_on_console(), &[]);
            }
            Effect::PauseHoldsTimerOnly => self.toast(
                ToastKey::PauseTimerOnly,
                &text::pause_timer_only(),
                ToastTone::Warning,
            ),
            Effect::PlanTimer(timer) => {
                if let Some(run) = &mut self.run {
                    run.held_by_user = timer == fennecpace_core::control::belt::PlanTimer::Hold;
                }
            }
        }
    }

    /// A request on `axis` will be sent as a different value: a toast says so, unless it was only
    /// snapped to the machine's increment.
    fn target_resolved(
        &mut self,
        axis: Axis,
        asked: &str,
        sent: &str,
        adjustment: Option<Adjustment>,
    ) {
        if let Some(notice) = text::adjusted(asked, sent, adjustment) {
            self.toast(ToastKey::TargetLimited(axis), &notice, ToastTone::Warning);
        }
    }

    /// The machine did not confirm a command: the blocking notice, and what it teaches about
    /// the machine.
    fn command_failed(&mut self, command: BeltCommand, outcome: CommandOutcome) {
        let kind = match command {
            BeltCommand::Speed(_) => Some(Kind::Speed),
            BeltCommand::Incline(_) => Some(Kind::Incline),
            BeltCommand::Start => Some(Kind::Start),
            BeltCommand::Stop => Some(Kind::Stop),
            BeltCommand::Pause | BeltCommand::RequestControl => None,
        };
        // A command replaced or dropped by the app itself is not an answer of the machine.
        if let Some(kind) = kind
            && !matches!(
                outcome,
                CommandOutcome::Superseded | CommandOutcome::Cancelled
            )
        {
            self.check.belt_event(&BeltEvent::Failed {
                kind,
                response: check::response_name(outcome),
            });
        }
        if outcome == CommandOutcome::OpCodeNotSupported
            && matches!(
                command,
                BeltCommand::Start | BeltCommand::Stop | BeltCommand::Pause
            )
        {
            self.start_stop = view::Support::No;
        }
        let axis = match command {
            BeltCommand::Speed(_) => Some(Axis::Speed),
            BeltCommand::Incline(_) => Some(Axis::Incline),
            BeltCommand::Start
            | BeltCommand::Stop
            | BeltCommand::Pause
            | BeltCommand::RequestControl => None,
        };
        if axis == Some(Axis::Speed)
            && let Some(w) = self.run.as_mut().and_then(|r| r.workout.as_mut())
        {
            // The belt did not take the led speed: the next step ramps from its start.
            w.engine.cancel_lead();
        }
        if let Some(notice) = text::command_failed(command, outcome, self.settings.units) {
            let clears: Vec<ToastKey> = axis
                .map(|a| vec![ToastKey::TargetLimited(a), ToastKey::Refused(a)])
                .unwrap_or_default();
            self.block(notice, &clears);
        }
    }

    /// Shows an informational notice as a toast.
    fn toast(&mut self, key: ToastKey, notice: &Notice, tone: ToastTone) {
        self.toasts.push(key, &notice.title, &notice.message, tone);
    }

    /// Shows a blocking notice in the command banner; toasts about the same thing go.
    fn block(&mut self, notice: Notice, clears: &[ToastKey]) {
        for &key in clears {
            self.toasts.remove(key);
        }
        self.notice = Some(notice);
    }

    /// The machine wins: it changed something; the app follows and says so. In a workout the
    /// console sheet asks whether to keep the value; in a free run a toast says it.
    fn machine_changed(&mut self, change: MachineChange) {
        let units = self.settings.units;
        let (axis, label, console_value) = match change {
            MachineChange::Speed(speed) => (
                Axis::Speed,
                fields::speed_label(speed, units),
                view::int(speed.centi_kmh()),
            ),
            MachineChange::Incline(incline) => (
                Axis::Incline,
                fields::incline_label(incline),
                view::int(incline.deci_percent()),
            ),
            MachineChange::Stopped(_) => {
                if let Some(run) = &mut self.run
                    && run.stopping
                {
                    run.stop_confirmed = true;
                }
                return;
            }
            MachineChange::Paused | MachineChange::Started => return,
        };
        let Some(run) = &mut self.run else {
            return;
        };
        if run.stopping {
            // The belt is being stopped; the controller finishes the stop on its own.
            return;
        }
        let Some(w) = run.workout.as_mut() else {
            self.toasts.push(
                ToastKey::ConsoleChange(axis),
                &format!("{} changed on the treadmill → {label}", axis.label()),
                "FennecPace follows the machine.",
                ToastTone::Warning,
            );
            return;
        };
        let desired = w.engine.desired();
        let plan = match axis {
            Axis::Speed => {
                w.sent_speed = None;
                view::int(desired.speed.map_or(0, Speed::centi_kmh))
            }
            Axis::Incline => {
                w.sent_incline = None;
                view::int(desired.incline.map_or(0, Incline::deci_percent))
            }
        };
        w.console_override(axis);
        run.console = Some(ConsoleNotice {
            axis,
            console_value,
            plan_value: plan,
        });
        self.toasts.remove(ToastKey::ConsoleChange(axis));
    }

    /// Caps never lie above the machine range: lowered (and stored) when a machine reports a
    /// smaller maximum.
    fn fit_caps_to_machine(&mut self, capabilities: &Capabilities) {
        let mut changed = false;
        if let RangeReport::Valid(range) = capabilities.speed_range
            && self.settings.cap_speed > range.maximum()
        {
            self.settings.cap_speed = range.maximum();
            changed = true;
        }
        if let RangeReport::Valid(range) = capabilities.inclination_range
            && self.settings.cap_incline > range.maximum()
        {
            self.settings.cap_incline = range.maximum().max(CAP_INCLINE_RANGE.0);
            changed = true;
        }
        if changed {
            self.apply_caps();
        }
    }

    fn apply_caps(&mut self) {
        let caps = self.settings.caps();
        self.intent_to_belt(Intent::SetCaps(caps));
        self.update_ramp_lead();
        self.save();
    }

    fn save(&mut self) {
        self.out.push(Command::SaveSettings(self.settings.clone()));
    }

    fn save_workouts(&mut self) {
        self.out
            .push(Command::SaveWorkouts(self.catalogue.saved().to_vec()));
    }

    /// The ramp rate of the live belt controller, 0.01 km/h per second.
    #[must_use]
    pub const fn live_ramp_rate(&self) -> u16 {
        self.belt.ramp().step.get()
    }

    /// A new belt controller for a new device: nothing of an earlier link carries over.
    fn fresh_belt(&mut self) {
        self.belt = BeltController::new(self.settings.control_config(), self.settings.caps());
        self.capabilities = None;
        self.start_stop = view::Support::Unknown;
        self.offer = None;
        self.targets = TargetView::default();
        self.last_data = None;
        self.since_data = None;
    }

    // --- link -----------------------------------------------------------------------------

    fn session_ready(&self) -> bool {
        self.belt.session_state() == SessionState::Ready
    }

    fn connect(&mut self, device: DeviceId) {
        if self.run.is_some() || self.link != Link::Idle {
            return;
        }
        self.fresh_belt();
        self.backoff.reset();
        self.failed = None;
        self.device = Some(device.clone());
        self.link = Link::Connecting { attempt: 0 };
        self.out.push(Command::Connect(device));
    }

    fn disconnect(&mut self, key: &str) {
        if self.run.is_some() || self.device.as_ref().is_none_or(|d| d.key() != key) {
            return;
        }
        if self.link != Link::Idle {
            self.out.push(Command::Disconnect);
        }
        self.link = Link::Idle;
        self.device = None;
        self.failed = None;
        self.feed(BeltInput::Session(Event::LinkDown));
    }

    fn link_up(&mut self) {
        match self.link {
            Link::Connecting { .. } => {
                self.link = Link::Up;
                self.feed(BeltInput::Session(Event::LinkUp));
            }
            // Nobody asked for this link (any more): close it.
            Link::Idle | Link::Up | Link::Lost { .. } => self.out.push(Command::Disconnect),
        }
    }

    fn connect_failed(&mut self, reason: &str) {
        match self.link {
            Link::Connecting { attempt: 0 } => {
                self.link = Link::Idle;
                self.failed = self.device.clone();
                self.toasts.push(
                    ToastKey::ConnectFailed,
                    "Could not connect",
                    reason,
                    ToastTone::Warning,
                );
            }
            Link::Connecting { attempt } => {
                self.link = Link::Lost {
                    retry_in: self.backoff.next_delay(),
                    attempt: attempt.saturating_add(1),
                };
            }
            Link::Idle | Link::Up | Link::Lost { .. } => {}
        }
    }

    fn link_down(&mut self) {
        self.feed(BeltInput::Session(Event::LinkDown));
        match self.link {
            Link::Up => {
                self.link = Link::Lost {
                    retry_in: self.backoff.next_delay(),
                    attempt: 1,
                };
            }
            Link::Connecting { attempt } if attempt > 0 => {
                self.link = Link::Lost {
                    retry_in: self.backoff.next_delay(),
                    attempt: attempt.saturating_add(1),
                };
            }
            Link::Connecting { .. } => self.connect_failed("the link closed while connecting"),
            Link::Idle | Link::Lost { .. } => {}
        }
    }

    // --- heart-rate sensor -------------------------------------------------------------------

    /// The sensors the user can connect: those the scan found, and the simulated one while the
    /// feature `simulated-treadmill` is on.
    fn sensor_offered(&self, id: &SensorId) -> Option<String> {
        match id {
            SensorId::Simulator => self
                .feature(Feature::SimulatedTreadmill)
                .then(|| "Simulated sensor".to_owned()),
            SensorId::Ble(key) => self
                .found
                .iter()
                .find(|f| &f.id == key && f.kind == FoundKind::HeartRateSensor)
                .map(|f| {
                    f.name
                        .clone()
                        .unwrap_or_else(|| "Heart-rate sensor".to_owned())
                }),
        }
    }

    /// Connects a sensor the user picked, and remembers it.
    fn connect_sensor(&mut self, id: SensorId) {
        if !self.feature(Feature::HeartRateSensor) {
            return;
        }
        let Some(name) = self.sensor_offered(&id) else {
            return;
        };
        self.sensor.connect(id.clone(), &name, &mut self.out);
        if self.settings.hr_sensor.as_deref() != Some(id.key()) {
            self.settings.hr_sensor = Some(id.key().to_owned());
            self.save();
        }
    }

    /// Connects the stored sensor when it is offered and no sensor is connected.
    fn reconnect_stored_sensor(&mut self) {
        if !self.feature(Feature::HeartRateSensor) || !self.sensor.is_idle() {
            return;
        }
        let Some(id) = self.settings.hr_sensor.as_deref().map(SensorId::from_key) else {
            return;
        };
        if let Some(name) = self.sensor_offered(&id) {
            self.sensor.connect(id, &name, &mut self.out);
        }
    }

    fn retry_now(&mut self) {
        if let Link::Lost { attempt, .. } = self.link {
            self.link = Link::Lost {
                retry_in: Duration::ZERO,
                attempt,
            };
            self.reconnect_due(Duration::ZERO);
        }
    }

    fn reconnect_due(&mut self, elapsed: Duration) {
        if let Link::Lost { retry_in, attempt } = self.link {
            let left = retry_in.saturating_sub(elapsed);
            if left.is_zero() {
                if let Some(device) = self.device.clone() {
                    self.link = Link::Connecting { attempt };
                    self.out.push(Command::Connect(device));
                } else {
                    self.link = Link::Idle;
                }
            } else {
                self.link = Link::Lost {
                    retry_in: left,
                    attempt,
                };
            }
        }
    }

    fn gatt(&mut self, result: &GattResult) {
        let event = match result {
            GattResult::Subscribed {
                characteristic,
                result,
            } => Event::Subscribed {
                characteristic: *characteristic,
                result: *result,
            },
            GattResult::Read {
                characteristic,
                result,
            } => Event::ReadDone {
                characteristic: *characteristic,
                result: result.as_ref().map(Vec::as_slice).map_err(|e| *e),
            },
            GattResult::Written { id, result } => Event::Written {
                id: *id,
                result: *result,
            },
        };
        self.feed(BeltInput::Session(event));
    }

    // --- time -----------------------------------------------------------------------------

    fn tick(&mut self, elapsed: Duration, now: UnixMillis) {
        self.now = now;
        self.toasts.tick(elapsed);
        self.feed(BeltInput::Session(Event::Elapsed(elapsed)));
        self.since_data = self.since_data.map(|age| age.saturating_add(elapsed));
        self.reconnect_due(elapsed);
        self.sensor.tick(elapsed, &mut self.out);
        self.check.tick(elapsed);
        if !self.sensor_restored {
            self.sensor_restored = true;
            self.reconnect_stored_sensor();
        }
        if let Closing::Stopping { waited, limit } = self.closing {
            self.closing = Closing::Stopping {
                waited: waited.saturating_add(elapsed),
                limit,
            };
        }
        self.sync_timers();
        let link_ok = self.link_ok();
        let reading = self.reading();
        let (speed, incline) = self.measured();
        let heart_rate = self.heart_rate();
        let mut events = Vec::new();
        let mut laps = Vec::new();
        if let Some(run) = &mut self.run {
            if !link_ok {
                run.link_lost = run.link_lost.saturating_add(elapsed);
            }
            run.cue_elapsed = run.cue_elapsed.saturating_add(elapsed);
            if let Some(lap) = run.recorder.tick(elapsed, &reading) {
                laps.push(lap);
            }
            if run.timers_running {
                let active = run.recorder.summary().active_time;
                run.chart.sample(active, speed, incline, heart_rate);
            }
            if let Some(w) = &mut run.workout {
                events = w.engine.tick(TickInput {
                    elapsed,
                    total_distance: reading.total_distance,
                    speed: Some(reading.speed),
                });
            }
        }
        for lap in laps {
            self.flash(lap);
        }
        self.engine_events(events);
    }

    /// The machine's latest values for the recorder and the engine.
    fn reading(&self) -> Reading {
        let data = self.last_data.as_ref();
        Reading {
            speed: Speed::from_centi_kmh(data.and_then(|d| d.instantaneous_speed).unwrap_or(0)),
            incline: self.belt.machine().measured_incline(),
            total_distance: data
                .and_then(|d| d.total_distance)
                .map(|d| Distance::from_metres(d.get())),
            heart_rate: self.heart_rate(),
        }
    }

    /// The heart rate to show and record, from the best source: a connected heart-rate sensor
    /// with skin contact and a fresh reading wins, otherwise the treadmill's own value.
    fn heart_rate(&self) -> Option<u16> {
        self.sensor.bpm().or_else(|| self.treadmill_heart_rate())
    }

    /// Where [`Self::heart_rate`] comes from now, in plain words; `None` without a value.
    fn heart_rate_source(&self) -> Option<&'static str> {
        if self.sensor.bpm().is_some() {
            Some(self.sensor.source_word())
        } else if self.treadmill_heart_rate().is_some() {
            Some("treadmill")
        } else {
            None
        }
    }

    /// The heart rate the treadmill reports, while its data is fresh; `None` without a reading,
    /// for 0 bpm (no contact) and once the data is older than [`DATA_STALE_AFTER`].
    fn treadmill_heart_rate(&self) -> Option<u16> {
        if !self.since_data.is_some_and(|age| age <= DATA_STALE_AFTER) {
            return None;
        }
        self.last_data
            .as_ref()
            .and_then(|d| d.heart_rate)
            .filter(|&bpm| bpm > 0)
            .map(u16::from)
    }

    /// The zone of the current heart rate, 1 to 5, while the feature `heart-rate-zones` is on.
    fn hr_zone(&self) -> Option<usize> {
        if !self.feature(Feature::HeartRateZones) {
            return None;
        }
        self.heart_rate()
            .and_then(|bpm| self.settings.hr_zones.zone_of(bpm))
    }

    /// The link is up and the write gate is open: the app can act on the belt.
    fn link_ok(&self) -> bool {
        self.link == Link::Up && self.session_ready() && self.belt.gate() == GateState::Open
    }

    fn timers_should_run(&self) -> bool {
        let Some(run) = &self.run else {
            return false;
        };
        self.link_ok()
            && self.belt.machine().belt_running()
            && !run.held_by_user
            && !run.stopping
            && run.workout.as_ref().is_none_or(|w| w.confirmed)
    }

    /// Starts, holds or releases the recorder and the engine to match [`Self::timers_should_run`].
    fn sync_timers(&mut self) {
        let running = self.timers_should_run();
        let Some(run) = &mut self.run else {
            return;
        };
        let mut events = Vec::new();
        if running {
            run.recorder.resume();
            if let Some(w) = &mut run.workout {
                match w.engine.phase() {
                    EnginePhase::Ready => events = w.engine.start().unwrap_or_default(),
                    EnginePhase::Paused => events = w.engine.resume().unwrap_or_default(),
                    EnginePhase::Running | EnginePhase::Finished(_) => {}
                }
                if !run.timers_running {
                    // After a pause or a stop the machine may have dropped the targets: ask
                    // for the step's targets again.
                    w.sent_speed = None;
                    w.sent_incline = None;
                }
            }
        } else {
            run.recorder.pause();
            if let Some(w) = &mut run.workout
                && w.engine.phase() == EnginePhase::Running
            {
                events = w.engine.pause().unwrap_or_default();
            }
        }
        run.timers_running = running;
        self.engine_events(events);
    }

    fn engine_events(&mut self, events: Vec<EngineEvent>) {
        if let Some(run) = &mut self.run {
            run.cues.engine_events(&events);
        }
        for event in events {
            match event {
                EngineEvent::StepEnded(_) => {
                    let lap = self
                        .run
                        .as_mut()
                        .and_then(|run| run.recorder.lap(LapTrigger::Step));
                    if let Some(lap) = lap {
                        self.flash(lap);
                    }
                }
                EngineEvent::Finished(FinishReason::Completed) => {
                    // The workout is over; the belt is stopped the same way as with the Stop
                    // button, so the run screen with its Stop stays until the belt is still.
                    self.stop();
                }
                EngineEvent::StepStarted(info) => {
                    if let Some(run) = &mut self.run {
                        let active = run.recorder.summary().active_time;
                        run.chart.step(active, info.index);
                    }
                }
                EngineEvent::NextStep(_)
                | EngineEvent::Countdown(_)
                | EngineEvent::Paused
                | EngineEvent::Resumed
                | EngineEvent::Finished(FinishReason::Stopped) => {}
            }
        }
    }

    fn flash(&mut self, lap: fennecpace_core::session::Lap) {
        if let Some(run) = &mut self.run {
            // Step laps have the step start's cue; the last lap of a run none.
            if matches!(lap.trigger, LapTrigger::Manual | LapTrigger::Auto) {
                run.cues.lap();
            }
            let shown = history::lap(&lap, run.recorder.samples());
            let active = run.recorder.summary().active_time;
            run.chart.lap(active, shown.number);
            run.flash = LapFlash {
                serial: run.flash.serial.saturating_add(1),
                number: shown.number,
                distance_m: shown.distance_m,
                time_ms: shown.time_ms,
                avg_hr: shown.avg_hr,
            };
        }
    }

    /// Runs after every input: timers, workout targets, end of a stopping run.
    fn settle(&mut self) {
        self.sync_timers();
        self.push_targets();
        // A stop that still waits for the machine's first report after a reconnect is not
        // over, and one that expired did not stop anything: "no speed reported yet" is not
        // "the belt stands".
        let finished = self.run.as_ref().is_some_and(|run| {
            run.stopping
                && self.link == Link::Up
                && self.session_ready()
                && (run.stop_confirmed
                    || (self.belt.stop_state() == StopState::Idle
                        && !self.belt.stop_expired()
                        && !self.belt.machine().belt_moving()))
        });
        // A Stop that was held but could not be sent within its minute: nothing is written for
        // it any more, and the run ends as a stopped run. While a close is being asked the run
        // stays, so that the sheet can ask again.
        let expired = self.closing == Closing::No
            && self.belt.stop_expired()
            && self.run.as_ref().is_some_and(|run| run.stopping);
        if finished || expired {
            self.finish_run(true);
        }
        self.settle_close();
        self.poll_check();
        self.update_cues();
    }

    // --- check my treadmill ---------------------------------------------------------------

    /// The belt as the control test's script may see it.
    fn belt_snapshot(&self) -> Belt {
        let machine = self.belt.machine();
        Belt {
            link_ok: self.link_ok(),
            in_control: self.belt.control() == ControlState::Granted,
            link_idle: self.link == Link::Idle,
            running: machine.belt_running(),
            speed: machine.measured_speed().map(|s| i32::from(s.centi_kmh())),
            incline: machine
                .measured_incline()
                .map(|i| i32::from(i.deci_percent())),
            target_speed: self.targets.speed.map(|s| i32::from(s.centi_kmh())),
            speed_pending: self.targets.speed_goal.is_some(),
            target_incline: self.targets.incline.map(|i| i32::from(i.deci_percent())),
            incline_pending: self.targets.incline_goal.is_some(),
            run_open: self.run.is_some(),
        }
    }

    /// What the belt controller would write now on each axis: caps and machine range applied.
    fn test_plan(&self) -> Plan {
        Plan {
            speed: self.belt.speed_bounds().ok().map(|b| Bounds {
                low: i32::from(b.lowest().centi_kmh()),
                high: i32::from(b.highest().centi_kmh()),
                step: i32::from(b.limits().increment().get()),
            }),
            incline: self.belt.incline_bounds().ok().map(|b| Bounds {
                low: i32::from(b.lowest().deci_percent()),
                high: i32::from(b.highest().deci_percent()),
                step: i32::from(b.limits().increment().get()),
            }),
        }
    }

    /// Moves the check on after every input.
    fn poll_check(&mut self) {
        if !self.check.is_open() {
            return;
        }
        let wishes = self.check.poll(&self.belt_snapshot(), self.test_plan());
        self.grant(wishes);
    }

    /// Does what the check asked for.
    fn grant(&mut self, wishes: Vec<Wish>) {
        for wish in wishes {
            match wish {
                Wish::StartCheck(device) => {
                    // The check uses a link of its own: the app's is closed first.
                    if let Some(key) = self.device.as_ref().map(|d| d.key().to_owned()) {
                        self.disconnect(&key);
                    }
                    self.out.push(Command::StartCheck(device));
                }
                Wish::CancelCheck => self.out.push(Command::CancelCheck),
                Wish::Connect(device) => {
                    if self.device.as_ref() != Some(&device)
                        && let Some(key) = self.device.as_ref().map(|d| d.key().to_owned())
                    {
                        self.disconnect(&key);
                    }
                    self.connect(device);
                }
                Wish::Disconnect(device) => self.disconnect(device.key()),
                Wish::OpenRun => self.start_free_run(),
                Wish::Belt(ask) => self.ask_belt(ask),
                Wish::Export {
                    file_name,
                    contents,
                } => self.out.push(Command::ExportReport {
                    file_name,
                    contents,
                }),
                Wish::SimProfile(profile) => self.out.push(Command::SimProfile(profile)),
            }
        }
    }

    /// One step of the control test, as the intent the run screen's own control sends. Only
    /// during the test's run; the belt controller decides what is written, as for any intent.
    fn ask_belt(&mut self, ask: Ask) {
        if self.run.is_none() || !self.check.is_testing() {
            return;
        }
        match ask {
            Ask::Start => self.intent_to_belt(Intent::Start),
            Ask::Speed(value) => self.intent_to_belt(Intent::SetSpeed(speed_of(i64::from(value)))),
            Ask::Incline(value) => {
                self.intent_to_belt(Intent::SetIncline(incline_of(i64::from(value))));
            }
            Ask::Stop => self.stop(),
        }
    }

    /// The device with this UI key, if the check may be run on it: the simulator while its
    /// feature is on, or a treadmill of the last scan. With its name.
    fn checkable(&self, key: &str) -> Option<(DeviceId, String)> {
        if key == types::SIMULATOR_KEY {
            return self
                .feature(Feature::SimulatedTreadmill)
                .then(|| (DeviceId::Simulator, "Simulated treadmill".to_owned()));
        }
        self.found
            .iter()
            .find(|f| f.id == key && f.kind == FoundKind::Treadmill)
            .map(|f| {
                (
                    DeviceId::Ble(f.id.clone()),
                    f.name.clone().unwrap_or_else(|| "Treadmill".to_owned()),
                )
            })
    }

    fn check_intent(&mut self, intent: UiIntent) {
        // The entry point is the feature's gate; what is open may always be left.
        let enabled = self.feature(Feature::MachineCheck);
        let wishes: Vec<Wish> = match intent {
            UiIntent::CheckDevice(key) => {
                if !enabled || self.run.is_some() {
                    return;
                }
                let Some((device, name)) = self.checkable(&key) else {
                    return;
                };
                self.check.start(device, name).into_iter().collect()
            }
            UiIntent::CancelCheck => self.check.cancel().into_iter().collect(),
            UiIntent::CloseCheck => self.check.close(),
            UiIntent::ExportCheck => {
                let stamp = fennecpace_scan::time::utc(
                    std::time::UNIX_EPOCH + Duration::from_millis(self.now.0),
                )
                .compact;
                self.check.export(&stamp).into_iter().collect()
            }
            UiIntent::StartControlTest => {
                if !enabled || self.run.is_some() {
                    return;
                }
                self.check.request_test().into_iter().collect()
            }
            UiIntent::ConfirmControlTest => {
                if self.run.is_some() || !self.link_ok() {
                    return;
                }
                self.check.confirm_test().into_iter().collect()
            }
            UiIntent::CancelControlTest => self.check.cancel_test().into_iter().collect(),
            UiIntent::SetCheckProfile(index) => {
                if !enabled || self.run.is_some() {
                    return;
                }
                let wish = self.check.set_profile(index);
                // The simulator changes machine only while nothing is connected to it.
                if wish.is_some() && self.device == Some(DeviceId::Simulator) {
                    self.disconnect(types::SIMULATOR_KEY);
                }
                wish.into_iter().collect()
            }
            _ => return,
        };
        self.grant(wishes);
    }

    /// Hands the run's state to the cue tracker after every input, and sounds what it returns.
    fn update_cues(&mut self) {
        let active = self.timers_should_run();
        let ready = self.link == Link::Up && self.session_ready();
        let measured_speed = self.belt.machine().measured_speed();
        let goal_speed = self.targets.speed_goal.or(self.targets.speed);
        let speed_increment = self.speed_increment();
        let settings = self.settings.cue_settings();
        let volume = self.settings.volume;
        let Some(run) = &mut self.run else {
            return;
        };
        let input = CueInput {
            elapsed: std::mem::take(&mut run.cue_elapsed),
            workout: run.workout.as_ref().map(|w| w.engine.snapshot()),
            goal_speed,
            measured_speed,
            speed_increment,
            active,
            // The blocking safety notices of a run: link lost, console override.
            warning: !ready || run.console.is_some(),
            settings,
        };
        if let Some(cue) = run.cues.update(&input) {
            self.out.push(Command::PlayCue(cue, volume));
        }
    }

    // --- closing the window ---------------------------------------------------------------

    fn close_requested(&mut self) {
        match self.closing {
            Closing::No if self.run.is_some() => {
                self.closing = Closing::Asking {
                    acknowledged: false,
                };
            }
            Closing::No => self.closing = Closing::Done(CloseOutcome::NoRun),
            // A second request changes nothing: it neither answers the sheet nor skips the
            // stop sequence.
            Closing::Asking { .. }
            | Closing::Stopping { .. }
            | Closing::Interrupted
            | Closing::Done(_) => {}
        }
    }

    /// Back to the run. Not once the stop sequence runs: a stop is not taken back.
    fn cancel_close(&mut self) {
        if matches!(self.closing, Closing::Asking { .. } | Closing::Interrupted) {
            self.closing = Closing::No;
        }
    }

    fn confirm_close(&mut self) {
        let acknowledged = match self.closing {
            Closing::Asking { acknowledged } => acknowledged,
            Closing::Interrupted => true,
            Closing::No | Closing::Stopping { .. } | Closing::Done(_) => return,
        };
        if self.belt.can_stop_or_slow() {
            let limit = self.close_wait_limit();
            // A stop already under way is left alone: a second Stop would cut its ramp short.
            let under_way = self.run.as_ref().is_some_and(|run| run.stopping)
                && self.belt.stop_state() != StopState::Idle;
            if !under_way {
                self.stop();
            }
            self.closing = Closing::Stopping {
                waited: Duration::ZERO,
                limit,
            };
        } else if acknowledged {
            // Nothing can be sent and the user said twice that they know.
            self.finish_run(true);
            self.closing = Closing::Done(CloseOutcome::NothingSent);
        } else {
            self.closing = Closing::Asking { acknowledged: true };
        }
    }

    /// The longest wait for the stop sequence of a close: [`CLOSE_WAIT_MARGIN`] plus the time
    /// the configured ramp needs from the belt speed now (the speed cap, if the machine has
    /// not reported one) down to zero.
    fn close_wait_limit(&self) -> Duration {
        let speed = self
            .belt
            .machine()
            .measured_speed()
            .map_or(self.settings.cap_speed, Speed::centi_kmh);
        // The ramp makes one step of `ramp_rate` per second.
        let ramp = u64::from(speed).div_ceil(u64::from(self.live_ramp_rate()));
        CLOSE_WAIT_MARGIN.saturating_add(Duration::from_secs(ramp))
    }

    /// Moves a close request on after every input.
    fn settle_close(&mut self) {
        match self.closing {
            Closing::No | Closing::Done(_) => {}
            // The run ended another way while the sheet was open; the user may close again.
            Closing::Asking { .. } if self.run.is_none() => self.closing = Closing::No,
            // The belt can be reached again: closing goes through the stop sequence after all.
            Closing::Asking { acknowledged: true } if self.belt.can_stop_or_slow() => {
                self.closing = Closing::Asking {
                    acknowledged: false,
                };
            }
            Closing::Asking { .. } => {}
            // The latched Stop expired: the belt was not stopped and will not be by itself.
            // The question starts over.
            Closing::Interrupted if self.belt.stop_expired() => {
                self.closing = Closing::Asking {
                    acknowledged: false,
                };
            }
            // The stop was carried out after all (the belt controller latched it).
            Closing::Interrupted if self.run.is_none() => {
                self.closing = Closing::Done(CloseOutcome::BeltStopped);
            }
            Closing::Interrupted if self.belt.can_stop_or_slow() => {
                self.closing = Closing::Stopping {
                    waited: Duration::ZERO,
                    limit: self.close_wait_limit(),
                };
            }
            Closing::Interrupted => {}
            Closing::Stopping { waited, limit } => {
                if self.run.is_none() {
                    self.closing = Closing::Done(CloseOutcome::BeltStopped);
                } else if self.belt.stop_expired() {
                    // The Stop waited its minute with the link up and nothing to write.
                    self.finish_run(true);
                    self.closing = Closing::Done(CloseOutcome::TimedOut);
                } else if !self.belt.can_stop_or_slow() {
                    // The link dropped during the stop sequence: nothing more can be sent.
                    // Not closed silently, however long it takes; the sheet asks again.
                    self.closing = Closing::Interrupted;
                } else if self.belt.stop_state() == StopState::Idle {
                    // The app has done what it can and the belt still moves: only the console
                    // can stop it, and the notice says so.
                    self.finish_run(true);
                    self.closing = Closing::Done(CloseOutcome::SlowedOnly);
                } else if waited >= limit {
                    self.finish_run(true);
                    self.closing = Closing::Done(CloseOutcome::TimedOut);
                }
            }
        }
    }

    /// Hands the current step's targets to the belt controller, each once (confirm before a plan
    /// first changes the belt: only after the start confirmation).
    fn push_targets(&mut self) {
        let mut intents = Vec::new();
        if let Some(run) = &mut self.run
            && !run.stopping
            && let Some(w) = &mut run.workout
            && w.confirmed
        {
            let desired = w.engine.desired();
            match desired.speed {
                Some(speed) if w.sent_speed != Some(speed) => {
                    w.sent_speed = Some(speed);
                    intents.push(Intent::SetSpeed(speed));
                }
                Some(_) => {}
                None => w.sent_speed = None,
            }
            match desired.incline {
                Some(incline) if w.sent_incline != Some(incline) => {
                    w.sent_incline = Some(incline);
                    intents.push(Intent::SetIncline(incline));
                }
                Some(_) => {}
                None => w.sent_incline = None,
            }
        }
        for intent in intents {
            self.intent_to_belt(intent);
        }
    }

    // --- runs -----------------------------------------------------------------------------

    fn new_run(&self, workout: Option<WorkoutRun>) -> RunState {
        RunState {
            recorder: Recorder::new(self.settings.recorder_config(workout.is_some())),
            workout,
            held_by_user: false,
            stopping: false,
            stop_confirmed: false,
            flash: LapFlash::default(),
            console: None,
            link_lost: Duration::ZERO,
            timers_running: false,
            chart: Chart::default(),
            cues: CueTracker::new(),
            cue_elapsed: Duration::ZERO,
        }
    }

    fn start_free_run(&mut self) {
        if self.run.is_some() || !self.session_ready() || self.link != Link::Up {
            return;
        }
        self.notice = None;
        self.run = Some(self.new_run(None));
    }

    fn speed_increment(&self) -> Speed {
        self.speed_range().map_or(PREVIEW_INCREMENT, |range| {
            Speed::from_centi_kmh(range.increment())
        })
    }

    fn start_selected(&mut self) {
        if self.run.is_some() {
            return;
        }
        if !self.session_ready() || self.link != Link::Up {
            // Nothing to run on: show where to connect.
            self.navigate(Page::Devices);
            return;
        }
        // The run gets its own copy: editing or deleting the workout later leaves it alone.
        let Some(workout) = self.catalogue.shown().cloned() else {
            return;
        };
        if workout.validate().is_err() {
            return;
        }
        let config = EngineConfig {
            speed_increment: self.speed_increment(),
            ramp_lead: self.ramp_lead(),
            ..EngineConfig::default()
        };
        let Ok(engine) = Engine::new(&workout, PaceTable::new(), config, TodayOffset::NONE) else {
            return;
        };
        self.notice = None;
        self.run = Some(self.new_run(Some(WorkoutRun {
            workout,
            engine,
            confirmed: false,
            sent_speed: None,
            sent_incline: None,
        })));
    }

    fn navigate(&mut self, page: Page) {
        self.nav = NavRequest {
            serial: self.nav.serial.wrapping_add(1).max(1),
            page,
        };
    }

    /// Whether the workout would go above the caps (the start sheet keeps Start off).
    fn workout_over_cap(&self, w: &WorkoutRun) -> bool {
        workouts::figures(
            w.engine.plan(),
            w.engine.snapshot().today_offset,
            self.speed_increment(),
        )
        .over(&self.settings.caps())
    }

    fn confirm_start(&mut self) {
        let gate_open = self.belt.gate() == GateState::Open;
        let over = match self.run.as_ref().and_then(|r| r.workout.as_ref()) {
            Some(w) if !w.confirmed => self.workout_over_cap(w),
            _ => return,
        };
        if over || !gate_open || !self.session_ready() {
            return;
        }
        if let Some(w) = self.run.as_mut().and_then(|r| r.workout.as_mut()) {
            w.confirmed = true;
        }
    }

    fn cancel_start(&mut self) {
        if self
            .run
            .as_ref()
            .and_then(|r| r.workout.as_ref())
            .is_some_and(|w| !w.confirmed)
        {
            // Nothing was sent and nothing recorded.
            self.run = None;
            self.notice = None;
        }
    }

    /// Stop (safety rule: Stop is always on screen during a run): passed to the belt controller in
    /// every state, run or not.
    fn stop(&mut self) {
        let mut last_lap = None;
        if let Some(run) = &mut self.run {
            run.stopping = true;
            if let Some(w) = &mut run.workout
                && let Ok(events) = w.engine.stop()
                && events
                    .iter()
                    .any(|e| matches!(e, EngineEvent::StepEnded(_)))
            {
                // The step in progress ends here; it becomes the last lap.
                last_lap = run.recorder.lap(LapTrigger::Step);
            }
        }
        if let Some(lap) = last_lap {
            self.flash(lap);
        }
        // A control test ends with this Stop, whoever asked for it.
        self.check.stop_seen();
        self.intent_to_belt(Intent::Stop);
    }

    /// Ends the run; saves it if `save` and anything was recorded.
    fn finish_run(&mut self, save: bool) {
        let Some(run) = self.run.take() else {
            return;
        };
        self.notice = None;
        let summary = run.recorder.summary();
        // The run of a control test is not a run of the user's: it is in the report instead.
        let save = save && !self.check.is_testing();
        if !save || (summary.active_time.is_zero() && summary.distance.metres() == 0) {
            return;
        }
        self.runs_saved = self.runs_saved.saturating_add(1);
        let id = RunId::from_u128((u128::from(self.now.0) << 64) | u128::from(self.runs_saved));
        let name = run
            .workout
            .as_ref()
            .map_or_else(|| "Free run".to_owned(), |w| w.workout.name.clone());
        let workout_id = run.workout.as_ref().map(|w| w.workout.id);
        let data = self.last_data.as_ref();
        let kcal = data
            .and_then(|d| d.energy)
            .map_or(0, |e| u32::from(e.total));
        let climb_m = data
            .and_then(|d| d.elevation_gain)
            .map_or(0, |e| u32::from(e.positive) / 10);
        let record = run.recorder.finish(id, self.now, workout_id);
        self.history.add(SavedRun {
            record,
            name,
            kcal,
            climb_m,
            link_lost: run.link_lost,
        });
        self.navigate(Page::History);
    }

    // --- intents --------------------------------------------------------------------------

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per UI callback; each arm is a call or a guard"
    )]
    fn intent(&mut self, intent: UiIntent) {
        match intent {
            UiIntent::StartScan => {
                if !self.scanning {
                    self.scanning = true;
                    self.scan_message.clear();
                    self.out.push(Command::StartScan);
                }
            }
            UiIntent::StopScan => {
                if self.scanning {
                    self.scanning = false;
                    self.out.push(Command::StopScan);
                }
            }
            // The check screen covers the pages: nothing connects under it.
            UiIntent::Connect(_) | UiIntent::ConnectSimulator if self.check.is_open() => {}
            UiIntent::Connect(id) => match self.found.iter().find(|f| f.id == id).map(|f| f.kind) {
                Some(FoundKind::Treadmill) => self.connect(DeviceId::Ble(id)),
                Some(FoundKind::HeartRateSensor) => self.connect_sensor(SensorId::Ble(id)),
                None if id == sensor::SIM_SENSOR_KEY => self.connect_sensor(SensorId::Simulator),
                None => {}
            },
            UiIntent::ConnectSimulator => {
                if self.feature(Feature::SimulatedTreadmill) {
                    self.connect(DeviceId::Simulator);
                }
            }
            UiIntent::Disconnect(key) => {
                if self.sensor.disconnect(&key, &mut self.out) {
                    // The user let it go: do not reconnect it next time.
                    if self.settings.hr_sensor.take().is_some() {
                        self.save();
                    }
                } else {
                    self.disconnect(&key);
                }
            }
            UiIntent::RequestControl => {
                if self.session_ready() {
                    self.intent_to_belt(Intent::RequestControl);
                }
            }
            UiIntent::StartFreeRun => {
                if !self.check.is_open() {
                    self.start_free_run();
                }
            }
            UiIntent::RequestSpeed(value) => {
                if self.can_request() {
                    self.intent_to_belt(Intent::SetSpeed(speed_of(i64::from(value))));
                }
            }
            UiIntent::RequestSpeedDelta(delta) => {
                if self.can_request() {
                    let base = self
                        .targets
                        .speed_goal
                        .or(self.targets.speed)
                        .or(self.belt.machine().measured_speed())
                        .map_or(0, Speed::centi_kmh);
                    let next = i64::from(base).saturating_add(i64::from(delta));
                    self.intent_to_belt(Intent::SetSpeed(speed_of(next)));
                }
            }
            UiIntent::RequestIncline(value) => {
                if self.can_request() {
                    self.intent_to_belt(Intent::SetIncline(incline_of(i64::from(value))));
                }
            }
            UiIntent::RequestInclineDelta(delta) => {
                if self.can_request() {
                    let base = self
                        .targets
                        .incline_goal
                        .or(self.targets.incline)
                        .or(self.belt.machine().measured_incline())
                        .map_or(0, Incline::deci_percent);
                    let next = i64::from(base).saturating_add(i64::from(delta));
                    self.intent_to_belt(Intent::SetIncline(incline_of(next)));
                }
            }
            UiIntent::Lap => {
                if let Some(run) = &mut self.run
                    && run.timers_running
                    && let Some(lap) = run.recorder.lap(LapTrigger::Manual)
                {
                    self.flash(lap);
                }
            }
            UiIntent::Pause => {
                if !self.check.is_testing()
                    && self
                        .run
                        .as_ref()
                        .is_some_and(|r| !r.stopping && !r.held_by_user)
                {
                    self.intent_to_belt(Intent::Pause);
                }
            }
            UiIntent::Resume => {
                if self
                    .run
                    .as_ref()
                    .is_some_and(|r| !r.stopping && r.held_by_user)
                {
                    self.intent_to_belt(Intent::Start);
                }
            }
            UiIntent::Stop => self.stop(),
            UiIntent::SkipStep => {
                let events = self
                    .active_workout()
                    .and_then(|w| w.engine.skip().ok())
                    .unwrap_or_default();
                self.engine_events(events);
            }
            UiIntent::ExtendStep(seconds) => {
                if seconds > 0
                    && let Some(w) = self.active_workout()
                {
                    // Refused only for a step that is not timed or a counter overflow: then
                    // nothing changes, and the run screen shows the step as it is.
                    let _ = w.engine.extend_step();
                }
            }
            UiIntent::AddRep => {
                if let Some(w) = self.active_workout() {
                    // Refused outside a repeat or on overflow: nothing changes then.
                    let _ = w.engine.add_rep();
                }
            }
            UiIntent::SetTodayOffset(offset) => {
                if let Some(w) = self.run.as_mut().and_then(|r| r.workout.as_mut()) {
                    let offset = i16::try_from(
                        offset.clamp(-i32::from(MAX_TODAY_OFFSET), i32::from(MAX_TODAY_OFFSET)),
                    )
                    .unwrap_or(0);
                    w.engine
                        .set_today_offset(TodayOffset::from_secs_per_km(offset));
                }
            }
            UiIntent::ConfirmStart => self.confirm_start(),
            UiIntent::CancelStart => self.cancel_start(),
            UiIntent::KeepConsoleValue | UiIntent::DismissConsoleOverride => {
                if let Some(run) = &mut self.run {
                    run.console = None;
                }
            }
            UiIntent::BackToPlan => {
                if let Some(run) = &mut self.run
                    && run.console.take().is_some()
                    && let Some(w) = &mut run.workout
                    && w.engine.back_to_plan().is_ok()
                {
                    w.sent_speed = None;
                    w.sent_incline = None;
                }
            }
            UiIntent::RetryLink => self.retry_now(),
            UiIntent::EndRunAndSave => {
                // Offered on the link-lost banner: the belt cannot be reached from here.
                if self.run.is_some() && !self.link_ok() {
                    self.finish_run(true);
                }
            }
            UiIntent::SendAndResume => self.answer_reconnect(true),
            UiIntent::KeepBeltAsIs => self.answer_reconnect(false),
            UiIntent::DismissCommandFailure => self.notice = None,
            UiIntent::DismissToast(id) => self.toasts.dismiss(id),
            UiIntent::HoldToast(id, held) => self.toasts.hold(id, held),
            UiIntent::StartSelected => {
                if !self.check.is_open() {
                    self.start_selected();
                }
            }
            UiIntent::SelectRun(index) => self.history.select(index),
            UiIntent::SetUnits(units) => {
                self.settings.units = units;
                self.save();
            }
            UiIntent::SetAutoLap(choice) => {
                self.settings.auto_lap = choice;
                self.save();
            }
            UiIntent::SetOption(key, on) => {
                self.settings.set_option(key, on);
                self.rebuild_belt_if_idle();
                self.save();
            }
            UiIntent::ChangeCapSpeed(delta) => self.change_cap_speed(delta),
            UiIntent::ChangeCapIncline(delta) => self.change_cap_incline(delta),
            UiIntent::ChangeRampRate(delta) => self.change_ramp_rate(delta),
            UiIntent::ChangeHrMax(delta) => self.change_hr_zones(|z| z.change_max(delta)),
            UiIntent::ChangeHrZoneUpper(number, delta) => {
                self.change_hr_zones(|z| z.change_upper(number, delta));
            }
            UiIntent::ResetHrZones => self.change_hr_zones(zones::HrZones::reset),
            UiIntent::SetDensity(density) => {
                if self.settings.density != density {
                    self.settings.density = density;
                    self.save();
                }
            }
            UiIntent::SetVolume(volume) => {
                if self.settings.volume != volume {
                    self.settings.volume = volume;
                    self.save();
                }
                // Let the user hear the new level.
                self.out.push(Command::PlayCue(Cue::StepStart, volume));
            }
            UiIntent::TestSound => {
                self.out
                    .push(Command::PlayCue(Cue::StepStart, self.settings.volume));
            }
            UiIntent::SetFeature(key, on) => {
                if self.settings.set_feature(&key, on) {
                    self.update_ramp_lead();
                    self.save();
                }
            }
            UiIntent::Sim(op) => self.sim_op(op),
            UiIntent::SelectWorkout(_)
            | UiIntent::NewWorkout
            | UiIntent::DuplicateWorkout(_)
            | UiIntent::RenameWorkout(..)
            | UiIntent::DeleteWorkout(_)
            | UiIntent::UndoDelete
            | UiIntent::DismissUndo
            | UiIntent::AddStep
            | UiIntent::AddRepeat
            | UiIntent::AddStepToRepeat(_)
            | UiIntent::RemoveRow { .. }
            | UiIntent::MoveRow { .. }
            | UiIntent::SetStepKind { .. }
            | UiIntent::SetStepEnd { .. }
            | UiIntent::SetTargetMode { .. }
            | UiIntent::SetField { .. }
            | UiIntent::SetSkipLastRecovery(..)
            | UiIntent::PasteEdited(_)
            | UiIntent::PasteApply(_) => self.workout_intent(intent),
            UiIntent::CheckDevice(_)
            | UiIntent::CancelCheck
            | UiIntent::CloseCheck
            | UiIntent::ExportCheck
            | UiIntent::StartControlTest
            | UiIntent::ConfirmControlTest
            | UiIntent::CancelControlTest
            | UiIntent::SetCheckProfile(_) => self.check_intent(intent),
            UiIntent::CloseRequested => self.close_requested(),
            UiIntent::ConfirmClose => self.confirm_close(),
            UiIntent::CancelClose => self.cancel_close(),
        }
    }

    /// The Workouts page: list, names, editor, paste. Every change of the saved workouts is
    /// stored. Edits of a template are ignored (the catalogue refuses them).
    fn workout_intent(&mut self, intent: UiIntent) {
        let units = self.settings.units;
        let c = &mut self.catalogue;
        let saved = match intent {
            UiIntent::SelectWorkout(index) => {
                c.select(index);
                false
            }
            UiIntent::NewWorkout => c.new_workout(),
            UiIntent::DuplicateWorkout(index) => c.duplicate(index),
            UiIntent::RenameWorkout(index, name) => c.rename(index, &name),
            UiIntent::DeleteWorkout(index) => c.delete(index),
            UiIntent::UndoDelete => c.undo_delete(),
            UiIntent::DismissUndo => {
                c.dismiss_undo();
                false
            }
            UiIntent::AddStep => c.edit_structure(editor::add_step),
            UiIntent::AddRepeat => c.edit_structure(editor::add_repeat),
            UiIntent::AddStepToRepeat(block) => match row_ref(block, -1) {
                Some(at) => c.edit_structure(|b| editor::add_step_to_repeat(b, at.block)),
                None => false,
            },
            UiIntent::RemoveRow { block, step } => match row_ref(block, step) {
                Some(at) => c.edit_structure(|b| editor::remove(b, at)),
                None => false,
            },
            UiIntent::MoveRow { block, step, delta } => match row_ref(block, step) {
                Some(at) => c.edit_structure(|b| editor::move_row(b, at, delta)),
                None => false,
            },
            UiIntent::SetStepKind { block, step, kind } => match row_ref(block, step) {
                Some(at) => c.set_step(at, |s| s.kind = workouts::core_step_kind(kind)),
                None => false,
            },
            UiIntent::SetStepEnd { block, step, end } => match row_ref(block, step) {
                Some(at) => c.set_step(at, |s| editor::set_end(s, end)),
                None => false,
            },
            UiIntent::SetTargetMode { block, step, mode } => match row_ref(block, step) {
                Some(at) => c.set_step(at, |s| editor::set_target_mode(s, mode)),
                None => false,
            },
            UiIntent::SetField {
                block,
                step,
                field,
                text,
            } => match row_ref(block, step) {
                Some(at) => c.set_field(at, field, &text, units),
                None => false,
            },
            UiIntent::SetSkipLastRecovery(block, on) => match row_ref(block, -1) {
                Some(at) => c.set_skip_last_recovery(at.block, on),
                None => false,
            },
            UiIntent::PasteEdited(text) => {
                c.paste_edited(&text);
                false
            }
            UiIntent::PasteApply(text) => c.paste_apply(&text),
            _ => false,
        };
        if saved {
            self.save_workouts();
        }
    }

    /// Applies a change to the heart-rate zones and stores them if they changed.
    fn change_hr_zones(&mut self, change: impl FnOnce(&mut zones::HrZones)) {
        let before = self.settings.hr_zones;
        change(&mut self.settings.hr_zones);
        if self.settings.hr_zones != before {
            self.save();
        }
    }

    /// Ramp rate: stepped and clamped to [`RAMP_RATE_RANGE`], stored, and applied to the live
    /// belt controller at once (its next ramp step uses it; it never jumps).
    fn change_ramp_rate(&mut self, delta: i32) {
        let next = step_u16(
            self.settings.ramp_rate,
            delta,
            RAMP_RATE_RANGE.0,
            RAMP_RATE_RANGE.1,
        );
        if next == self.settings.ramp_rate {
            return;
        }
        self.settings.ramp_rate = next;
        self.intent_to_belt(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(next)));
        self.update_ramp_lead();
        self.save();
    }

    /// The ramp lead for a workout, from the `ramp-lead` feature, the ramp rate and the highest
    /// speed the belt controller would write; `None` while the feature is off.
    fn ramp_lead(&self) -> Option<RampLead> {
        self.feature(Feature::RampLead).then(|| RampLead {
            speed_limit: self.belt.speed_bounds().ok().map(|b| b.highest().speed()),
            ..RampLead::new(RampRate::from_centi_kmh_per_s(self.settings.ramp_rate))
        })
    }

    /// Hands the current ramp lead to a running workout's engine.
    fn update_ramp_lead(&mut self) {
        let lead = self.ramp_lead();
        if let Some(w) = self.run.as_mut().and_then(|r| r.workout.as_mut()) {
            w.engine.set_ramp_lead(lead);
        }
    }

    /// A workout that has started and is not over.
    fn active_workout(&mut self) -> Option<&mut WorkoutRun> {
        self.run
            .as_mut()
            .filter(|r| !r.stopping)
            .and_then(|r| r.workout.as_mut())
            .filter(|w| {
                w.confirmed
                    && matches!(w.engine.phase(), EnginePhase::Running | EnginePhase::Paused)
            })
    }

    /// Target requests come from the run screen only, and not while its start sheet is open.
    /// During a control test the run screen is not shown: its script asks, not the user.
    fn can_request(&self) -> bool {
        !self.check.is_testing()
            && self
                .run
                .as_ref()
                .is_some_and(|r| r.workout.as_ref().is_none_or(|w| w.confirmed))
    }

    fn answer_reconnect(&mut self, resume: bool) {
        // Not while the belt is being stopped: the reconnect sheet is not shown then, and
        // there is nothing to resume.
        if self.run.as_ref().is_none_or(|run| run.stopping)
            || self.belt.gate() != GateState::AwaitingConfirmation
        {
            return;
        }
        if !resume && let Some(w) = self.run.as_mut().and_then(|r| r.workout.as_mut()) {
            // The belt stays as it is for the rest of this step; the next step sends its own
            // targets.
            w.console_override(Axis::Speed);
            w.console_override(Axis::Incline);
        }
        self.offer = None;
        self.intent_to_belt(Intent::ConfirmReconnect { resume });
        // What the controller now pursues is what was confirmed; do not send it twice.
        if let Some(w) = self.run.as_mut().and_then(|r| r.workout.as_mut()) {
            let desired = w.engine.desired();
            w.sent_speed = desired.speed;
            w.sent_incline = desired.incline;
        }
    }

    fn rebuild_belt_if_idle(&mut self) {
        if self.link == Link::Idle && self.run.is_none() {
            self.fresh_belt();
        }
    }

    /// The machine's speed range, if it reported a usable one.
    fn speed_range(&self) -> Option<SpeedRange> {
        match self.capabilities?.speed_range {
            RangeReport::Valid(range) => Some(range),
            // Absent, invalid or malformed: nothing usable.
            _ => None,
        }
    }

    /// The machine's inclination range, if it reported a usable one.
    fn incline_range(&self) -> Option<InclinationRange> {
        match self.capabilities?.inclination_range {
            RangeReport::Valid(range) => Some(range),
            // Absent, invalid or malformed: nothing usable.
            _ => None,
        }
    }

    /// The speed cap's settable range: [`CAP_SPEED_RANGE`] narrowed to the machine range.
    fn machine_speed_bounds(&self) -> (u16, u16) {
        self.speed_range().map_or(CAP_SPEED_RANGE, |range| {
            (
                range.minimum().max(CAP_SPEED_RANGE.0),
                range.maximum().min(CAP_SPEED_RANGE.1),
            )
        })
    }

    /// The incline cap's settable range: [`CAP_INCLINE_RANGE`] narrowed to the machine range.
    fn machine_incline_bounds(&self) -> (i16, i16) {
        self.incline_range().map_or(CAP_INCLINE_RANGE, |range| {
            (
                range.minimum().max(CAP_INCLINE_RANGE.0),
                range.maximum().min(CAP_INCLINE_RANGE.1),
            )
        })
    }

    fn change_cap_speed(&mut self, delta: i32) {
        let (low, high) = self.machine_speed_bounds();
        self.settings.cap_speed = step_u16(self.settings.cap_speed, delta, low, high);
        self.apply_caps();
    }

    fn change_cap_incline(&mut self, delta: i32) {
        let (low, high) = self.machine_incline_bounds();
        self.settings.cap_incline = step_i16(self.settings.cap_incline, delta, low, high);
        self.apply_caps();
    }

    fn sim_op(&mut self, op: SimOp) {
        if let SimOp::SensorContact(_) | SimOp::SensorInRange(_) = op {
            // Restoring is always allowed, so a fault cannot outlive the connection it was
            // set for.
            let restores = matches!(op, SimOp::SensorContact(true) | SimOp::SensorInRange(true));
            if restores || self.sensor.wanted() == Some(&SensorId::Simulator) {
                match op {
                    SimOp::SensorContact(on) => self.sim_sensor_faults.0 = on,
                    SimOp::SensorInRange(on) => self.sim_sensor_faults.1 = on,
                    _ => {}
                }
                self.out.push(Command::Sim(op));
            }
            return;
        }
        if self.device != Some(DeviceId::Simulator) || self.link == Link::Idle {
            return;
        }
        self.out.push(Command::Sim(op));
        if op == SimOp::RestoreLink {
            self.retry_now();
        }
    }
}

/// An editor row from the UI's integers: `step` -1 is a top-level row; other negatives are
/// not a row.
fn row_ref(block: i32, step: i32) -> Option<StepRef> {
    let block = usize::try_from(block).ok()?;
    let step = match step {
        -1 => None,
        step => Some(usize::try_from(step).ok()?),
    };
    Some(StepRef { block, step })
}

/// A speed from the UI's integer, saturating into the FTMS range.
fn speed_of(value: i64) -> Speed {
    Speed::from_centi_kmh(u16::try_from(value.max(0)).unwrap_or(u16::MAX))
}

/// An incline from the UI's integer, saturating.
fn incline_of(value: i64) -> Incline {
    let clamped = value.clamp(i64::from(i16::MIN), i64::from(i16::MAX));
    Incline::from_deci_percent(i16::try_from(clamped).unwrap_or(0))
}
