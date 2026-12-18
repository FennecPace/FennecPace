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
//! belt); after a dropout during a run the clock and the plan go on as the person does, and the
//! run carries on by itself if the belt still runs as before. If it does not, the timers hold,
//! the reconnect sheet is shown and only its answer opens the gate; a console change is
//! shown and the workout stops pursuing that target for the step (the machine wins); Stop is
//! passed on in every state (Stop is always available), and the run screen stays until the belt
//! has stopped.
//!
//! Every way a run ends is that one Stop: the Stop button, a workout that reaches its end, the
//! close sheet and the end of a control test (a discarded run was ended by it before). After
//! it the belt controller sets the deck level again
//! ([`fennecpace_core::control::belt::ControlConfig::level_after_stop`]); a pause does not.
//! A run ended with the link down, or by a Stop that waited for the link, leaves the deck as
//! it is: no incline is written before the reconnect is confirmed. Once that Stop was carried
//! out and the belt is stopped, the reconnect sheet comes up in its "belt stopped" form, over
//! the summary or whatever page is open, and offers to set the deck level
//! ([`App::level_due`]). "Level the deck" is the confirmation, and the sheet lists the one
//! incline write it sends; "Leave the deck as it is" confirms too and sends nothing. The run
//! is ended and saved before the sheet is shown, so the sheet holds back neither.
//!
//! A Stop held while the link is down is latched by the belt controller and carried out when
//! the link is back, before the reconnect confirmation (the one exception to rule 3, see
//! [`fennecpace_core::safety::link`]). The run then ends as after any stop, and the reconnect
//! sheet is not shown while it is being stopped. The latch lasts one minute. If the belt could
//! not be reached in that time the Stop is dropped and nothing is written for it; the run is
//! ended and saved all the same, and the reconnect that follows is like any other: no
//! levelling is offered for a Stop that was dropped.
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
//! # Leaving without a question
//!
//! A phone ends the app without asking (the app swiped out of the list of recent apps).
//! [`UiIntent::LeaveUnattended`] is the close for that: nobody can answer a sheet, so leaving
//! counts as holding Stop.
//!
//! - With no run open it closes at once.
//! - During a run it stops the belt as the Stop button does (gentle ramp, then the machine's
//!   Stop), saves the run and closes.
//! - The system grants little time, so the whole wait is at most [`LEAVE_WAIT`]. When
//!   [`LEAVE_HURRY`] of it is over and the belt is still being slowed, the machine's Stop goes
//!   out without the rest of the ramp.
//! - With the link down the Stop is latched as ever and carried out if the link returns within
//!   the wait. Otherwise the belt keeps its speed ([`CloseOutcome::NothingSent`]).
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
pub mod data;
pub mod editor;
pub mod fields;
pub mod foot_pod;
pub mod history;
pub mod journal;
pub mod local_time;
mod miles;
mod pace_intent;
pub mod pace_zones;
mod present;
pub mod quick;
pub mod safety_notice;
pub mod saved;
pub mod sensor;
pub mod settings;
pub mod steering;
pub mod text;
pub mod toasts;
pub mod transfer;
pub mod troubleshoot;
pub mod typed;
pub mod types;
mod update;
pub mod view;
pub mod voice;
pub mod voices;
pub mod workout_share;
pub mod workouts;
pub mod zones;

#[cfg(test)]
pub(crate) mod tests;

use std::time::Duration;

use fennecpace_core::control::belt::{
    BeltCommand, BeltController, Effect, Habits, Input as BeltInput, Intent, ReconnectOffer,
    StopState, TargetView,
};
use fennecpace_core::control::follow::{MachineChange, Motion};
use fennecpace_core::control::targets::RampRate;
use fennecpace_core::cues::{Cue, CueInput, CueTracker};
use fennecpace_core::features::{Feature, FeatureFlags};
use fennecpace_core::safety::caps::Adjustment;
use fennecpace_core::safety::link::{GateState, RUN_RECONNECT_DELAY, ReconnectBackoff};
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
    Action, Capabilities, Characteristic, CommandOutcome, ControlState, Event, RangeReport,
    SessionState,
};
use fennecpace_scan::runlog::IntentSource;

use self::chart::Chart;
use self::check::{Ask, Belt, BeltEvent, Bounds, Check, Kind, Plan, Wish};
use self::history::{History, RunFacts, StoredRun};
use self::journal::Journal;
use self::local_time::UtcOffset;
use self::saved::{SavedDevice, SavedDevices};
use self::sensor::{HrSensor, SensorId};
use self::settings::{
    CAP_INCLINE_RANGE, CAP_INCLINE_STEP, CAP_SPEED_RANGE, CAP_SPEED_STEP, GENTLE_STOP_SPEED_RANGE,
    GENTLE_STOP_SPEED_STEP, RAMP_RATE_RANGE, RAMP_RATE_STEP, RampPreset, Settings, step_i16,
    step_u16,
};
use self::steering::ControlFacts;
use self::text::Notice;
use self::toasts::{Axis, ToastKey, Toasts};
use self::troubleshoot::DebugExport;
pub use self::types::{
    AutoLapChoice, Command, Density, DeviceId, Found, FoundKind, GattResult, Input, ScanFailure,
    SettingKey, SimOp, SimSnapshot, UiIntent, Units, Volume,
};
use self::view::{LapFlash, NavRequest, Page, ToastTone};
use self::workouts::{Catalogue, Leave, PREVIEW_INCREMENT};
use crate::run_export::RunFormat;

/// Treadmill Data older than this counts as not live.
pub const DATA_STALE_AFTER: Duration = Duration::from_secs(5);

/// Largest today offset accepted, s/km either way.
pub const MAX_TODAY_OFFSET: i16 = 300;

/// How often the connect the user asked for is tried before it counts as failed. Machines often
/// miss the first attempt, for one while another device still holds them.
pub const CONNECT_TRIES: u8 = 3;

/// The pause between two of these tries.
pub const CONNECT_RETRY_DELAY: Duration = Duration::from_secs(3);

/// How long the Start button says that the belt is being started. Longer than the countdown
/// before a belt moves and the controller's one nudge after it
/// ([`fennecpace_core::control::belt::START_KICK_AFTER`]). Then Start can be pressed again.
pub const START_WAIT: Duration = Duration::from_secs(15);

/// The fixed part of the longest wait for the stop sequence of a confirmed close. The time the
/// configured ramp needs from the belt speed at the confirmation down to zero is added to it.
///
/// It covers what the stop sequence can wait for besides the ramp: the belt settling at
/// walking pace (10 s), an unanswered Stop (5 s) and an unanswered ramp step (5 s), with room
/// to spare. The sequence ends by itself well inside it; the limit is there so that the window
/// cannot stay open for ever.
pub const CLOSE_WAIT_MARGIN: Duration = Duration::from_secs(60);

/// The longest wait for the stop sequence when the app is left without a question
/// ([`UiIntent::LeaveUnattended`]). The phone's main thread waits meanwhile, and Android gives
/// a service 20 s before it counts the app as hung and ends it: the stop has to be out, the
/// run saved and the link closed before that.
pub const LEAVE_WAIT: Duration = Duration::from_secs(15);

/// When, within [`LEAVE_WAIT`], the rest of the gentle ramp is skipped.
pub const LEAVE_HURRY: Duration = Duration::from_secs(11);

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
    /// Nothing could be sent, and the user confirmed twice or left without being asked. The
    /// belt keeps its speed.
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

/// A close nobody can be asked about, under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Leaving {
    waited: Duration,
    /// The rest of the ramp was skipped.
    hurried: bool,
    /// The belt could be reached at some moment of the wait.
    reached: bool,
}

/// Where the treadmill link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// No device wanted.
    Idle,
    /// A connect is under way. `attempt` 0 is the user's connect (also when it is tried again,
    /// see [`CONNECT_TRIES`]), above 0 a reconnect.
    Connecting { attempt: u32 },
    /// Connected (the FTMS session may still be setting up).
    Up,
    /// The link dropped, or with `attempt` 0 the user's connect failed; the next attempt is due
    /// in `retry_in`.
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

/// The console changed targets during the run (safety rule: the machine wins, the app does not
/// fight). One message for both axes: a change of the other axis while it is shown joins it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConsoleNotice {
    /// The axis changed last, and what is said of it.
    axis: Axis,
    change: AxisChange,
    /// The other axis, if it was changed while this message was shown.
    other: Option<AxisChange>,
    /// Shown for this long since the last change. It goes by itself after
    /// [`toasts::BASE_LIFETIME`], which keeps the console's values, as "Keep" does.
    age: Duration,
}

impl ConsoleNotice {
    /// The message after a change of `axis`, joined with `shown`, the one on screen.
    fn after(shown: Option<Self>, axis: Axis, change: AxisChange) -> Self {
        Self {
            axis,
            change,
            other: shown.and_then(|s| {
                if s.axis == axis {
                    s.other
                } else {
                    Some(s.change)
                }
            }),
            age: Duration::ZERO,
        }
    }
}

/// What the console did to one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AxisChange {
    console_value: i32,
    /// What the step plans for this axis; `None`: it plans nothing ("back to plan" is not
    /// offered for it).
    plan_value: Option<i32>,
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
    /// The app can neither stop nor slow this machine, as far as the last usable link showed.
    /// Remembered for the time the link is down: nothing will come of a Stop held for it.
    beyond_control: bool,
    flash: LapFlash,
    console: Option<ConsoleNotice>,
    /// Speed and incline as the toast about console changes in a free run names them.
    console_labels: (Option<String>, Option<String>),
    /// Time without a usable link during the run.
    link_lost: Duration,
    /// The link dropped while the belt ran under this run, and nothing says yet that the belt
    /// does anything else: the person is taken to run on, so the timers do too. Ends when the
    /// link is back and the run carries on, or the user has to be asked.
    riding: bool,
    /// Start was asked for on the screen that waits for the belt, this long ago.
    start_asked: Option<Duration>,
    /// Wall clock when the run was opened.
    started_at: UnixMillis,
    /// Offset of local time from UTC when the run was opened.
    utc_offset: Option<UtcOffset>,
    /// The run is on the simulated treadmill.
    simulated: bool,
    /// The timers ran in the previous settle, to notice when they start again.
    timers_running: bool,
    /// Measured values over the active time, and lap and step markers.
    chart: Chart,
    /// Countdown, step and speed cues for the screen and the sound.
    cues: CueTracker,
    /// Fed time not yet handed to the cue tracker.
    cue_elapsed: Duration,
    /// The spoken cues of the run.
    voice: voice::Voice,
    /// When the recorder stood still, for the exported file.
    pauses: Vec<history::Pause>,
}

/// The grid of a workout's speeds: every 0.01 km/h. The belt controller writes speeds exactly and
/// rounds them, downwards, only for a machine that refuses them; rounding here as well would move
/// the belt off the planned speed, and above it half the time.
const EXACT_SPEED: Speed = Speed::from_centi_kmh(1);

/// A run that ended and was saved: its summary is on screen until the user finishes or
/// discards it. No run is open meanwhile and nothing is sent to the belt.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FinishedRun {
    /// The saved run, in the history.
    id: RunId,
    /// The plan that was run, after a workout.
    plan: Option<FinishedPlan>,
    /// The run ended without word from the machine that the belt stands: the summary warns
    /// until the machine says so.
    belt_may_move: bool,
}

/// What a finished workout's summary shows of its plan.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FinishedPlan {
    bars: Vec<view::ProfileBar>,
    /// Fastest planned belt speed, 0.01 km/h.
    peak: i32,
    steps_done: u64,
    steps: u64,
    completed: bool,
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
    /// How many times the connect the user asked for was tried.
    connect_tries: u8,
    /// A safety cue the user switched off: the sheet asks before it goes off.
    mute_pending: Option<voice::SafetyMute>,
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
    /// The Bluetooth devices the user has connected (never the simulated ones).
    saved: SavedDevices,
    /// What a control test found out about the simulated treadmill, until the app closes.
    sim_facts: Option<ControlFacts>,
    /// Why the last connect of a treadmill failed, by its key, for its card.
    treadmill_note: Option<(String, String)>,
    /// Why the last connect of a sensor failed, by its key, for its card.
    sensor_note: Option<(String, String)>,
    /// Fault state of the simulated sensor as set from the console panel: (contact, in range).
    sim_sensor_faults: (bool, bool),
    nav: NavRequest,
    /// Start was pressed on a workout with no treadmill to run it on: the Devices page offers
    /// that workout's start (and a cancel) in place of the free run until a run starts. Only an
    /// offer: the belt moves on the user's tap and the start sheet, as always.
    start_wanted: bool,
    /// Phone: counts the times the workout editor was left for the list (Back), so the UI
    /// closes it once the draft is resolved.
    editor_closed: i32,
    /// Why the last thing typed on the Pace tab was refused; "" = fine.
    pub(crate) pace_error: String,
    now: UnixMillis,
    /// Offset of local time from UTC now ([`Input::UtcOffset`]); `None`: not known.
    utc_offset: Option<UtcOffset>,
    runs_saved: u64,
    /// The run whose summary is on screen.
    finished: Option<FinishedRun>,
    /// The FIT export asked for by finishing a run is under way: its result is a toast.
    finish_export: bool,
    closing: Closing,
    /// The app is being left without a question ([`UiIntent::LeaveUnattended`]).
    leaving: Option<Leaving>,
    /// "Check my treadmill": the read-only check and the script of its control test. It
    /// never holds the belt controller; see [`check`].
    check: Check,
    /// "Your data": export and import of the user's data file.
    data: data::DataTransfer,
    /// The phone transfer's two sheets (feature `phone-transfer`): see [`transfer`].
    transfer: transfer::PhoneTransfer,
    /// Workout files of the library.
    share: workout_share::WorkoutShare,
    out: Vec<Command>,
    /// Notes for the session log. Written to, never read back: see [`journal`].
    journal: Journal,
    /// Where "Export debug info" stands.
    debug_export: DebugExport,
    /// The report of the last finished check of this session, for the debug export.
    last_check_report: Option<String>,
    /// The platform can keep the screen on (see [`Self::screen_on_wanted`]).
    screen_keeper: bool,
    /// The quick button editor's selected place in the speed and in the incline list.
    quick_selected: (usize, usize),
    /// The platform can speak (it has a speech engine for voice cues).
    voice_available: bool,
    /// Without speech: what the user can install to get it (shown in Settings).
    voice_hint: Option<String>,
    /// The platform offers the voice choice (the built-in voice can speak there).
    voices_offered: bool,
    /// The voice that ships with the app here ([`voices::VoiceChoice::BUNDLED`]); `None` on
    /// Android, where every voice is downloaded.
    bundled_voice: Option<voices::VoiceChoice>,
    /// The downloadable voices, by place in [`voices::VoiceChoice::ALL`].
    voice_stores: [voices::VoiceStore; voices::VoiceChoice::COUNT],
    /// The voice that speaks now (see [`voices::speaking`]).
    speaking: voices::VoiceChoice,
    /// "Send speed to a watch": the platform's foot pod. Data out only: see [`foot_pod`].
    foot_pod: foot_pod::FootPod,
    /// The update checker (Settings, "About"); `None`: this platform has none.
    updates: Option<fennecpace_update::Checker>,
    /// Time since the model started, for the update checker's schedule.
    uptime: Duration,
    /// The safety notice: up from the start until the user agrees ([`safety_notice`]).
    safety: safety_notice::Notice,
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
        let safety = safety_notice::Notice::at_start(settings.safety_notice);
        let mut app = Self {
            safety,
            settings,
            env_flags,
            belt,
            device: None,
            link: Link::Idle,
            failed: None,
            backoff: ReconnectBackoff::default(),
            connect_tries: 0,
            mute_pending: None,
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
            saved: SavedDevices::default(),
            sim_facts: None,
            treadmill_note: None,
            sensor_note: None,
            sim_sensor_faults: (true, true),
            nav: NavRequest::default(),
            start_wanted: false,
            editor_closed: 0,
            pace_error: String::new(),
            now: UnixMillis(0),
            utc_offset: None,
            runs_saved: 0,
            finished: None,
            finish_export: false,
            closing: Closing::No,
            leaving: None,
            check: Check::default(),
            data: data::DataTransfer::new(Some(crate::backup::pick::DIALOG_HINT.to_owned())),
            transfer: transfer::PhoneTransfer::default(),
            share: workout_share::WorkoutShare::default(),
            out: Vec::new(),
            journal: Journal::default(),
            debug_export: DebugExport::default(),
            last_check_report: None,
            screen_keeper: true,
            quick_selected: (0, 0),
            voice_available: false,
            voice_hint: None,
            voices_offered: false,
            bundled_voice: voices::VoiceChoice::BUNDLED,
            voice_stores: [voices::VoiceStore::Missing; voices::VoiceChoice::COUNT],
            speaking: voices::VoiceChoice::System,
            foot_pod: foot_pod::FootPod::default(),
            updates: None,
            uptime: Duration::ZERO,
        };
        app.sync_zones();
        app
    }

    /// The same model on a platform that can (`true`, the default) or cannot keep the screen
    /// on. Without it the setting says so; the wanted state is reported all the same.
    #[must_use]
    pub const fn with_screen_keeper(mut self, available: bool) -> Self {
        self.screen_keeper = available;
        self
    }

    /// Whether the display should stay on now: a run is open (waiting for the belt, running,
    /// paused, stopping, or with the link lost) or its summary is on screen, and the setting
    /// "Keep the screen on" is on. Off before a run and from Finish or Discard on
    /// the summary on. The platform does the keeping; a failure there never touches the run.
    #[must_use]
    pub fn screen_on_wanted(&self) -> bool {
        (self.run.is_some() || self.finished.is_some()) && self.settings.keep_screen_on
    }

    /// The same model on a platform that can (`true`) or cannot (`false`, the default) speak.
    /// Without speech the voice cues switch shows as unavailable and nothing is said.
    #[must_use]
    pub const fn with_voice(mut self, available: bool) -> Self {
        self.voice_available = available;
        self
    }

    /// The same model with what to install for speech when the platform cannot speak (see
    /// [`crate::speech::Speaker::install_hint`]); Settings shows it in place of "Not available
    /// on this device yet".
    #[must_use]
    pub fn with_voice_hint(mut self, hint: Option<String>) -> Self {
        self.voice_hint = hint;
        self
    }

    /// The same model on a platform that offers the voice choice (`offered`: the built-in voice
    /// can speak there), where `bundled` ships with the app (see
    /// [`voices::VoiceChoice::BUNDLED`]), with the downloaded voices `ready`. Sets the voice
    /// that speaks.
    #[must_use]
    pub fn with_voices(
        mut self,
        offered: bool,
        bundled: Option<voices::VoiceChoice>,
        ready: &[voices::VoiceChoice],
    ) -> Self {
        self.voices_offered = offered;
        self.bundled_voice = bundled;
        for voice in ready {
            if voice.downloadable(bundled) {
                self.voice_stores[voice.index()] = voices::VoiceStore::Ready;
            }
        }
        self.speaking = voices::VoiceChoice::System;
        self.speaking = self.next_speaking();
        self
    }

    /// The voice that speaks now; the speaker is told with [`Command::UseVoice`] whenever it
    /// changes.
    #[must_use]
    pub const fn speaking_voice(&self) -> voices::VoiceChoice {
        self.speaking
    }

    /// Whether `voice` can speak now, as far as the model knows.
    fn voice_usable(&self, voice: voices::VoiceChoice) -> bool {
        if voice == voices::VoiceChoice::System {
            true
        } else if Some(voice) == self.bundled_voice {
            self.voices_offered
        } else {
            self.voices_offered && self.voice_stores[voice.index()] == voices::VoiceStore::Ready
        }
    }

    fn next_speaking(&self) -> voices::VoiceChoice {
        voices::speaking(
            self.settings.voice,
            self.speaking,
            self.bundled_voice,
            |v| self.voice_usable(v),
        )
    }

    /// Tells the speaker when the voice that speaks changed.
    fn follow_voice(&mut self) {
        let next = self.next_speaking();
        if next != self.speaking {
            self.speaking = next;
            self.out.push(Command::UseVoice(next));
        }
    }

    /// Settings, "Voice": pick a voice. A voice that is not downloaded is not fetched: the
    /// voice before goes on until the user downloads it.
    fn set_voice(&mut self, index: i32) {
        let Some(voice) = voices::VoiceChoice::from_index(index) else {
            return;
        };
        if self.settings.voice != voice {
            self.settings.voice = voice;
            self.save();
        }
        self.follow_voice();
    }

    /// The button beside the voice: download, cancel or remove the chosen voice.
    fn voice_action(&mut self) {
        let voice = self.settings.voice;
        if !self.voices_offered || !voice.downloadable(self.bundled_voice) {
            return;
        }
        let slot = &mut self.voice_stores[voice.index()];
        match *slot {
            voices::VoiceStore::Missing | voices::VoiceStore::Failed(_) => {
                *slot = voices::VoiceStore::Downloading {
                    done: 0,
                    total: crate::voices::download_bytes(voice),
                };
                self.out.push(Command::DownloadVoice(voice));
            }
            voices::VoiceStore::Downloading { .. } => {
                self.out.push(Command::CancelVoiceDownload(voice));
            }
            voices::VoiceStore::Ready => {
                // The speaker lets go of the voice first, then its files go.
                *slot = voices::VoiceStore::Missing;
                self.follow_voice();
                self.out.push(Command::RemoveVoice(voice));
            }
        }
    }

    fn voice_report(&mut self, report: voices::VoiceReport) {
        match report {
            voices::VoiceReport::Progress(voice, done, total) => {
                let slot = &mut self.voice_stores[voice.index()];
                if matches!(slot, voices::VoiceStore::Downloading { .. }) {
                    *slot = voices::VoiceStore::Downloading { done, total };
                }
            }
            voices::VoiceReport::Downloaded(voice, result) => {
                self.voice_stores[voice.index()] = match result {
                    Ok(()) => voices::VoiceStore::Ready,
                    Err(voices::VoiceFailure::Cancelled) => voices::VoiceStore::Missing,
                    Err(failure) => voices::VoiceStore::Failed(failure),
                };
                self.follow_voice();
            }
            voices::VoiceReport::Removed(voice, removed) => {
                self.voice_stores[voice.index()] = if removed {
                    voices::VoiceStore::Missing
                } else {
                    voices::VoiceStore::Ready
                };
                self.follow_voice();
            }
        }
    }

    /// Voice cues are said: the feature is on, the user switched them on, the platform speaks.
    fn voice_on(&self) -> bool {
        self.voice_available && self.settings.voice_cues
    }

    /// The same model on a platform that imports a data file from where `import` says (the
    /// default: the desktop's file dialog) or, with `None`, cannot import one.
    #[must_use]
    pub fn with_data_import(mut self, import: Option<String>) -> Self {
        self.data = data::DataTransfer::new(import);
        self
    }

    /// The same model with the user's saved workouts (from `workouts.json`); the first is
    /// selected.
    #[must_use]
    pub fn with_workouts(mut self, saved: Vec<Workout>) -> Self {
        self.catalogue = std::mem::take(&mut self.catalogue).with_saved(saved);
        self.sync_zones();
        self
    }

    /// The same model with the devices the user connected before (from `devices.json`).
    /// Nothing is connected by this: a saved device connects when the user taps it.
    #[must_use]
    pub fn with_saved_devices(mut self, saved: SavedDevices) -> Self {
        self.saved = saved;
        self
    }

    /// The saved devices, most recently used first.
    #[must_use]
    pub fn saved_devices(&self) -> &[SavedDevice] {
        self.saved.list()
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

    /// The runs in the history.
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
        self.journal.begin(&self.recording(), &input);
        if self.safety.due && !self.safety.logged && self.journal.is_on() {
            self.safety.logged = true;
            self.journal.safety_notice(&false, &safety_notice::VERSION);
        }
        match input {
            Input::Ui(intent) => {
                self.intent(intent);
                self.sync_zones();
            }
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
            }
            Input::DeviceSeen(found) => {
                // Live data for the card, as if a scan had found it; nothing connects for it.
                match self.found.iter_mut().find(|f| f.id == found.id) {
                    Some(known) => *known = found,
                    None => self.found.push(found),
                }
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
            Input::SensorUp => {
                self.sensor.up(&mut self.out);
                self.remember_sensor();
            }
            Input::SensorConnectFailed(reason) => {
                let wanted = self.sensor.wanted().map(|id| id.key().to_owned());
                if self.sensor.connect_failed() {
                    self.sensor_note = wanted.map(|key| (key, reason.clone()));
                    self.toasts.push(
                        ToastKey::SensorConnectFailed,
                        "Could not connect the heart-rate sensor",
                        &reason,
                        ToastTone::Warning,
                    );
                }
            }
            Input::SensorDown => {
                let wanted = self.sensor.wanted().map(|id| id.key().to_owned());
                if self.sensor.down() {
                    self.sensor_note =
                        wanted.map(|key| (key, "the link closed while connecting".to_owned()));
                    self.toasts.push(
                        ToastKey::SensorConnectFailed,
                        "Could not connect the heart-rate sensor",
                        "the link closed while connecting",
                        ToastTone::Warning,
                    );
                }
            }
            Input::SensorMeasurement(value) => self.sensor.measurement(&value),
            Input::SensorLocation(value) => {
                self.sensor.location(&value);
                if let (Some(SensorId::Ble(id)), [raw]) = (self.sensor.wanted(), value.as_slice())
                    && self.saved.learn_location(id, *raw)
                {
                    self.save_devices();
                }
            }
            Input::CheckStage(stage) => self.check.stage(stage),
            Input::CheckDone(done) => {
                self.check.done(*done);
                // One test: after the reading it goes on by itself, up to the question before
                // the belt moves.
                if !self.safety.due {
                    self.check_intent(UiIntent::StartControlTest);
                }
            }
            Input::CheckFailed(reason) => self.check.failed(reason),
            Input::Exported(result) => self.check.exported(result),
            Input::RunsLoaded(list) => {
                self.history.loaded(list);
                self.want_series();
            }
            Input::RunSeries(id, samples) => self.history.series_loaded(id, samples),
            Input::UtcOffset(offset) => self.utc_offset = offset,
            Input::DebugExported(result) => self.debug_export.finished(result),
            Input::WorkoutsSaved(result) => {
                if let Some(leave) = self.catalogue.write_done(result) {
                    self.do_leave(leave);
                }
            }
            Input::RunFile(read) => self.run_file_read(read),
            Input::RunExported(result) => {
                if self.finish_export {
                    // Asked for by Finish: there is no export sheet to show the result in.
                    self.finish_export = false;
                    let (title, tone) = match &result {
                        Ok(_) => ("FIT file exported", ToastTone::Info),
                        Err(_) => ("FIT file not exported", ToastTone::Warning),
                    };
                    let (Ok(text) | Err(text)) = &result;
                    self.toasts.push(ToastKey::RunExport, title, text, tone);
                    self.history.exported(result);
                    self.history.dismiss_export();
                } else {
                    self.history.exported(result);
                }
            }
            Input::DataExported(result) => self.data.exported(result),
            Input::WorkoutFile(answer) => self.share_answer(answer),
            Input::ExportCancelled(kind) => match kind {
                crate::export::FileKind::CheckReport => self.check.export_cancelled(),
                crate::export::FileKind::DebugInfo => self.debug_export.cancelled(),
                crate::export::FileKind::Run => {
                    self.finish_export = false;
                    self.history.export_cancelled();
                }
                crate::export::FileKind::Data => self.data.export_cancelled(),
                crate::export::FileKind::Workouts => {
                    self.share_answer(workout_share::FileAnswer::Cancelled);
                }
            },
            Input::ImportReady(preview) => self.import_ready(preview),
            Input::CodesRead(read) => self.codes_read(read),
            Input::ImportCancelled => self.data.nothing_picked(),
            Input::ImportChoices(choices) => {
                self.data.choices(choices);
                if self.import_refused() && self.data.cancel_choice() {
                    // Connected while the files were listed.
                    self.data.refuse(data::REFUSED);
                }
            }
            Input::Imported(result) => self.imported(result),
            Input::AgreementSaved(result) => self.agreement_saved(result),
            Input::FootPod(state) => self.foot_pod_report(state),
            Input::FootPodNote(text) => self.foot_pod_note(&text),
            Input::FootPodHint(hint) => self.foot_pod_hint(hint),
            Input::Update(report) => self.update_report(report),
            Input::Voice(report) => self.voice_report(report),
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
        self.journal.intent(&intent);
        self.feed(BeltInput::Intent(intent));
    }

    fn effect(&mut self, effect: Effect) {
        self.journal.effect(&effect);
        if let Effect::Gatt(Action::Write { value, .. }) = &effect {
            self.check.sent(value);
        }
        match effect {
            Effect::Gatt(action) => self.out.push(Command::Gatt(action)),
            Effect::Connected { capabilities, .. } => {
                self.capabilities = Some(capabilities);
                self.steer();
                self.backoff.reset();
                self.failed = None;
                self.remember_treadmill();
            }
            Effect::Unusable(_) if self.run.is_some() => {
                // It was usable when the run began: a reconnect that went wrong half way.
                self.out.push(Command::Disconnect);
                self.link = Link::Lost {
                    retry_in: self.retry_delay(),
                    attempt: 1,
                };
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
                // Only a dropout hides the belt, it does not stop it.
                if let Some(run) = &mut self.run {
                    run.riding |= run.timers_running;
                } else {
                    // There is no run to carry on.
                    self.belt.ask_before_resuming();
                }
            }
            Effect::ConfirmReconnect(offer) => self.offer = Some(offer),
            Effect::CarriedOn { measured, request } => {
                self.offer = None;
                let faster = request
                    .speed
                    .filter(|&speed| speed > measured)
                    .map(|speed| {
                        // As it will be sent: never above the caps or the machine's maximum.
                        let sent = self
                            .belt
                            .speed_bounds()
                            .map_or(speed, |bounds| bounds.resolve(speed).target.speed());
                        fields::speed_label(sent, self.settings.units)
                    });
                self.toast(
                    ToastKey::CarriedOn,
                    &text::carried_on(faster.as_deref()),
                    ToastTone::Warning,
                );
            }
            // What the controller worked around is for the session log (above) and the report of
            // a control test, not the screen.
            Effect::Adapted(adaptation) => self
                .check
                .belt_event(&BeltEvent::Adapted(text::adapted(&adaptation))),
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
                    Intent::RequestControl => Some(Kind::Control),
                    Intent::Reset => Some(Kind::Reset),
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
                self.start_over();
                self.block(text::start_on_console(), &[]);
            }
            Effect::PauseHoldsTimerOnly => {
                let notice = text::pause_timer_only();
                self.check.belt_event(&BeltEvent::NotSent {
                    kind: Kind::Pause,
                    why: "The treadmill takes no Pause from the app.".to_owned(),
                });
                self.toast(ToastKey::PauseTimerOnly, &notice, ToastTone::Warning);
            }
            Effect::PlanTimer(timer) => {
                if let Some(run) = &mut self.run {
                    run.held_by_user = timer == fennecpace_core::control::belt::PlanTimer::Hold;
                }
            }
            // The deck was not set level after a stop. The belt is stopped all the same, so
            // this is no failed command to put on screen: no notice, no toast, nothing that
            // would cover the stopped state or the summary. The session log has it (above),
            // and the incline on screen is the one the machine reports.
            Effect::LevelFailed { .. } => {}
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
            BeltCommand::Pause => Some(Kind::Pause),
            BeltCommand::RequestControl => Some(Kind::Control),
            BeltCommand::Reset => Some(Kind::Reset),
        };
        // A command replaced or dropped by the app itself is not an answer of the machine.
        if let Some(kind) = kind
            && !matches!(
                outcome,
                CommandOutcome::Superseded | CommandOutcome::Cancelled | CommandOutcome::Overtaken
            )
        {
            self.check.belt_event(&BeltEvent::Failed {
                kind,
                response: check::response_name(outcome),
            });
        }
        if command == BeltCommand::Start {
            self.start_over();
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
            | BeltCommand::RequestControl
            | BeltCommand::Reset => None,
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
            // One toast for both axes, as the message in a workout.
            if !self.toasts.shows(ToastKey::ConsoleChange) {
                run.console_labels = (None, None);
            }
            match axis {
                Axis::Speed => run.console_labels.0 = Some(label),
                Axis::Incline => run.console_labels.1 = Some(label),
            }
            let title = match &run.console_labels {
                (Some(speed), Some(incline)) => {
                    format!("Changed on the treadmill → {speed} · {incline}")
                }
                (Some(label), None) | (None, Some(label)) => {
                    format!("{} changed on the treadmill → {label}", axis.label())
                }
                (None, None) => return,
            };
            self.toasts.push(
                ToastKey::ConsoleChange,
                &title,
                "FennecPace follows the machine.",
                ToastTone::Warning,
            );
            return;
        };
        // The step's plan, not what is desired now: after an earlier console change in this
        // step nothing is desired for the axis, but the plan to go back to is still there.
        let planned = w.engine.planned();
        let plan = match axis {
            Axis::Speed => {
                w.sent_speed = None;
                planned.speed.map(|speed| view::int(speed.centi_kmh()))
            }
            Axis::Incline => {
                w.sent_incline = None;
                planned
                    .incline
                    .map(|incline| view::int(incline.deci_percent()))
            }
        };
        w.console_override(axis);
        run.console = Some(ConsoleNotice::after(
            run.console,
            axis,
            AxisChange {
                console_value,
                plan_value: plan,
            },
        ));
        self.toasts.remove(ToastKey::ConsoleChange);
    }

    /// Hands the stored caps to the belt controller and stores them. The caps are the user's
    /// own choice: a machine with a smaller range never lowers or rewrites them (nothing does
    /// so on connect). What is written is bounded by the belt controller, which combines the
    /// caps with the range of the machine on the link (`fennecpace_core::safety::caps`).
    fn apply_caps(&mut self) {
        let caps = self.settings.caps();
        self.intent_to_belt(Intent::SetCaps(caps));
        self.update_ramp_lead();
        self.save();
    }

    fn save(&mut self) {
        self.out.push(Command::SaveSettings(self.settings.clone()));
    }

    /// Whether the safety notice is up: due from the start and not agreed to in this session.
    /// Never while a run is open (none can be opened while it is due).
    #[must_use]
    pub const fn safety_notice_shown(&self) -> bool {
        self.safety.due && self.run.is_none()
    }

    /// "I understand and agree": the notice goes, and its version is written to the settings
    /// file at once ([`Command::SaveAgreement`]; the answer is [`Self::agreement_saved`]).
    fn agree_safety_notice(&mut self) {
        if !self.safety.due {
            return;
        }
        self.safety.due = false;
        self.safety.writing = Some(self.settings.safety_notice);
        // A newer version agreed to before (an older app after a newer one) is kept.
        self.settings.safety_notice = self.settings.safety_notice.max(safety_notice::VERSION);
        self.journal.safety_notice(&true, &safety_notice::VERSION);
        self.out.push(Command::SaveAgreement(self.settings.clone()));
    }

    /// The store's answer to the agreement. On a failure the notice stays away for this
    /// session, a toast says the agreement was not saved, and the version in force goes back
    /// to the one before, so no later write stores it: the notice shows at the next start.
    fn agreement_saved(&mut self, result: Result<(), String>) {
        let Some(before) = self.safety.writing.take() else {
            return;
        };
        if let Err(why) = result {
            self.settings.safety_notice = before;
            self.toasts.push(
                ToastKey::SettingsNotSaved,
                "Agreement not saved",
                &format!("The safety notice will show again at the next start. ({why})"),
                ToastTone::Warning,
            );
        }
    }

    fn save_devices(&mut self) {
        self.out
            .push(Command::SaveDevices(self.saved.list().to_vec()));
    }

    /// The scanned device a saved one is: the one with its stored id; else, for a device whose
    /// id changed (a private address that rotates), the only scanned device of its kind with
    /// exactly its name that is not saved itself. A saved device without a name is matched by
    /// id only. Two or more such scanned candidates, or another saved entry of the same kind
    /// and name that the scan did not find by id either, match none: nothing is guessed. Ids
    /// are opaque strings from the platform and are only compared, never parsed.
    pub(super) fn resolve(&self, saved: &SavedDevice) -> Option<&Found> {
        if let Some(found) = self.found.iter().find(|f| f.id == saved.id) {
            return Some(found);
        }
        if saved.name.is_empty() {
            return None;
        }
        let twin = self.saved.list().iter().any(|d| {
            d.id != saved.id
                && d.kind == saved.kind
                && d.name == saved.name
                && !self.found.iter().any(|f| f.id == d.id)
        });
        if twin {
            return None;
        }
        let mut candidates = self.found.iter().filter(|f| {
            f.kind == saved.kind
                && f.name.as_deref() == Some(saved.name.as_str())
                && self.saved.get(&f.id).is_none()
        });
        match (candidates.next(), candidates.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    }

    /// The saved entry of the device with this id: stored under it, or resolved to it.
    pub(super) fn saved_for(&self, id: &str) -> Option<&SavedDevice> {
        self.saved.get(id).or_else(|| {
            self.saved
                .list()
                .iter()
                .find(|d| self.resolve(d).is_some_and(|f| f.id == id))
        })
    }

    /// Before `id` is remembered: if it is not saved under that id but a saved entry resolves
    /// to it (see [`Self::resolve`]: its id changed, same kind, exactly the same name, and no
    /// doubt about which device it is), that entry takes the new id. When the scan offered two
    /// devices with the saved name, none was resolved and the one the user picked becomes a new
    /// entry: nothing is guessed.
    fn adopt_id(&mut self, id: &str) {
        if self.saved.get(id).is_some() {
            return;
        }
        if let Some(old) = self.saved_for(id).map(|d| d.id.clone()) {
            self.saved.replace_id(&old, id);
        }
    }

    /// The connected Bluetooth treadmill is saved, or its entry updated. Never the simulator.
    fn remember_treadmill(&mut self) {
        let Some(DeviceId::Ble(id)) = &self.device else {
            return;
        };
        let name = self
            .found
            .iter()
            .find(|f| &f.id == id)
            .and_then(|f| f.name.clone());
        let id = id.clone();
        self.adopt_id(&id);
        if self
            .saved
            .remember(&id, FoundKind::Treadmill, name.as_deref(), self.now)
        {
            self.save_devices();
        }
    }

    /// The sensor that just came up is saved, or its entry updated. Never the simulated one,
    /// and only when the link is really up (a late "up" of a closed link saves nothing).
    fn remember_sensor(&mut self) {
        let Some(SensorId::Ble(id)) = self.sensor.wanted() else {
            return;
        };
        if self.sensor.status(&SensorId::Ble(id.clone())) != view::DeviceStatus::Connected {
            return;
        }
        // The advertised name only: a placeholder such as "Heart-rate sensor" is no name and
        // must never be matched as one. No name keeps the stored one.
        let name = self
            .found
            .iter()
            .find(|f| &f.id == id)
            .and_then(|f| f.name.clone());
        let id = id.clone();
        self.adopt_id(&id);
        if self
            .saved
            .remember(&id, FoundKind::HeartRateSensor, name.as_deref(), self.now)
        {
            self.save_devices();
        }
    }

    /// Keeps what the connected saved treadmill reports in its entry: fresh values replace
    /// stored ones. For display only; the belt controller has its own, from this link.
    fn learn_machine(&mut self) {
        let Some(DeviceId::Ble(id)) = &self.device else {
            return;
        };
        if self.link != Link::Up || !self.session_ready() {
            return;
        }
        let control = match self.belt.control() {
            ControlState::Granted | ControlState::Assumed => Some(true),
            ControlState::Denied(fennecpace_ftms::session::NoControl::NotConnected) => None,
            ControlState::Denied(_) => Some(false),
        };
        let machine = self.capabilities_view();
        let id = id.clone();
        if self.saved.learn_machine(&id, &machine, control) {
            self.save_devices();
        }
    }

    // --- what a control test found out ------------------------------------------------------

    /// What is known about the connected treadmill from a control test.
    fn facts(&self) -> Option<&ControlFacts> {
        match self.device.as_ref()? {
            DeviceId::Simulator => self.sim_facts.as_ref(),
            DeviceId::Ble(id) => self.saved.get(id)?.learned.facts.as_ref(),
        }
    }

    /// Stores `facts` for the connected treadmill: with the saved device, or for the simulated
    /// one until the app closes.
    fn keep_facts(&mut self, facts: Option<ControlFacts>) {
        match &self.device {
            None => {}
            Some(DeviceId::Simulator) => self.sim_facts = facts,
            Some(DeviceId::Ble(id)) => {
                let id = id.clone();
                if self.saved.learn_facts(&id, facts) {
                    self.save_devices();
                }
            }
        }
    }

    /// The treadmill has just said what it is: hands the belt controller what
    /// a control test found out about it, or drops that if the treadmill has changed since.
    fn steer(&mut self) {
        let mark = self.mark();
        let known = self.facts().cloned();
        let habits = match (&mark, &known) {
            (Some(mark), Some(facts)) if facts.machine == *mark => facts.habits(),
            (Some(_), Some(_)) => {
                self.journal
                    .remark(&"the treadmill reports other features: control test findings dropped");
                self.keep_facts(None);
                Habits::default()
            }
            // Not everything could be read this time: nothing is used and nothing is lost.
            _ => Habits::default(),
        };
        self.belt.set_habits(habits);
        if habits != Habits::default() {
            self.journal
                .remark(&format_args!("control test findings in use: {habits:?}"));
        }
    }

    /// Takes over what a control test that just ended found out.
    fn learn_control(&mut self) {
        let found = self.check.take_found();
        let mark = self.mark();
        if let (Some(mut found), Some(mark)) = (found, mark) {
            found.machine = mark;
            let mut facts = self.facts().cloned().unwrap_or_default();
            facts.merge(&found);
            self.journal
                .remark(&format_args!("control test found: {found:?}"));
            self.keep_facts(Some(facts));
        }
        self.use_facts();
    }

    /// What the connected treadmill says about itself, to compare.
    fn mark(&self) -> Option<String> {
        self.capabilities.as_ref().and_then(steering::machine_mark)
    }

    /// Hands the stored findings to the belt controller again.
    fn use_facts(&mut self) {
        let mark = self.mark();
        let habits = self
            .facts()
            .filter(|facts| mark.as_ref() == Some(&facts.machine))
            .map_or_else(Habits::default, ControlFacts::habits);
        let _none = self.belt.probe_spacing(None);
        self.belt.set_habits(habits);
    }

    /// The user allows commands to a treadmill that refuses control, or takes that back. Only
    /// after a test in which it obeyed, and not from within a run; taking it back works always.
    fn allow_despite_refusal(&mut self, allowed: bool) {
        if allowed && self.run.is_some() {
            return;
        }
        let Some(mut facts) = self.facts().cloned() else {
            return;
        };
        if allowed && facts.obeys_despite_refusal != Some(true) {
            return;
        }
        if facts.despite_refusal_allowed == allowed {
            return;
        }
        facts.despite_refusal_allowed = allowed;
        let what = if allowed {
            "the user allows commands although the treadmill refuses control"
        } else {
            "the user no longer allows commands without control"
        };
        self.journal.remark(&what);
        self.keep_facts(Some(facts));
        self.use_facts();
    }

    fn save_workouts(&mut self) {
        self.catalogue.note_write();
        self.out
            .push(Command::SaveWorkouts(self.catalogue.saved().to_vec()));
    }

    /// The ramp rate of the live belt controller, 0.01 km/h per second.
    #[must_use]
    pub const fn live_ramp_rate(&self) -> u16 {
        self.belt.ramp().step.get()
    }

    /// The caps of the live belt controller: speed in 0.01 km/h, incline in 0.1 %.
    #[must_use]
    pub const fn live_caps(&self) -> (u16, i16) {
        let caps = self.belt.caps();
        (
            caps.max_speed().centi_kmh(),
            caps.max_incline().deci_percent(),
        )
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
        // Second line of the safety notice's refusal (the first is in `intent`).
        if self.safety.due || self.run.is_some() || self.link != Link::Idle {
            return;
        }
        self.fresh_belt();
        self.backoff.reset();
        self.connect_tries = 1;
        self.failed = None;
        self.treadmill_note = None;
        self.device = Some(device.clone());
        self.link = Link::Connecting { attempt: 0 };
        self.journal.connecting(&self.device_note(&device), &0);
        self.out.push(Command::Connect(device));
    }

    fn disconnect(&mut self, key: &str) {
        if self.run.is_some() || self.device.as_ref().is_none_or(|d| d.key() != key) {
            return;
        }
        if self.link != Link::Idle {
            self.journal.closing();
            self.out.push(Command::Disconnect);
        }
        self.link = Link::Idle;
        self.device = None;
        self.failed = None;
        self.feed(BeltInput::Session(Event::LinkDown));
    }

    /// Whether the treadmill card with this key says "Connecting" and offers Cancel: a connect
    /// or reconnect is under way, the session is still being set up, or the link waits for its
    /// next attempt; and no run is active (see [`Self::cancel_connect`]).
    fn treadmill_cancellable(&self, key: &str) -> bool {
        self.run.is_none()
            && self.device.as_ref().is_some_and(|d| d.key() == key)
            && matches!(
                self.link_state(),
                view::LinkState::Connecting | view::LinkState::Lost
            )
    }

    /// Whether the sensor card with this key says "Connecting" (and offers Cancel).
    fn sensor_cancellable(&self, key: &str) -> bool {
        self.sensor.is_connecting() && self.sensor.wanted().is_some_and(|w| w.key() == key)
    }

    /// The user's Cancel on a card that says "Connecting".
    ///
    /// The attempt ends and the device goes back to idle: no toast, the saved entry stays, a
    /// link that is still made afterwards is closed again (the driver's generation, and
    /// [`Self::link_up`] / the sensor's own check for a link nobody wants). Nothing is sent to
    /// the belt; the other link is not touched.
    ///
    /// During a run the treadmill is never let go: a reconnect then is what brings back Stop
    /// and the live data, so its card offers no Cancel (the run screen has "End run and save")
    /// and a Cancel that arrives anyway changes nothing. A sensor connect can be cancelled
    /// at any time: it never reaches the belt.
    fn cancel_connect(&mut self, key: &str) {
        if self.sensor_cancellable(key) {
            let attempt = self.sensor.attempt();
            self.journal.sensor_cancelled(&attempt);
            self.sensor.disconnect(key, &mut self.out);
            // As for a disconnect: no longer the stored sensor; its saved entry stays.
            if self.settings.hr_sensor.take().is_some() {
                self.save();
            }
            return;
        }
        if !self.treadmill_cancellable(key) {
            return;
        }
        let Some(device) = self.device.clone() else {
            return;
        };
        let attempt = match self.link {
            Link::Connecting { attempt } | Link::Lost { attempt, .. } => attempt,
            Link::Idle | Link::Up => 0,
        };
        self.journal.cancelled(&self.device_note(&device), &attempt);
        self.out.push(Command::Disconnect);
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
            Link::Connecting { attempt: 0 } if self.connect_tries < CONNECT_TRIES => {
                self.connect_tries += 1;
                self.link = Link::Lost {
                    retry_in: CONNECT_RETRY_DELAY,
                    attempt: 0,
                };
            }
            Link::Connecting { attempt: 0 } => {
                self.link = Link::Idle;
                self.failed = self.device.clone();
                self.treadmill_note = self
                    .device
                    .as_ref()
                    .map(|d| (d.key().to_owned(), reason.to_owned()));
                self.toasts.push(
                    ToastKey::ConnectFailed,
                    "Could not connect",
                    reason,
                    ToastTone::Warning,
                );
            }
            Link::Connecting { attempt } => {
                self.link = Link::Lost {
                    retry_in: self.retry_delay(),
                    attempt: attempt.saturating_add(1),
                };
            }
            Link::Idle | Link::Up | Link::Lost { .. } => {}
        }
    }

    /// The pause before the next attempt to get a lost treadmill back. During a run it never
    /// grows beyond [`RUN_RECONNECT_DELAY`].
    fn retry_delay(&mut self) -> Duration {
        let delay = self.backoff.next_delay();
        if self.run.is_some() {
            delay.min(RUN_RECONNECT_DELAY)
        } else {
            delay
        }
    }

    fn link_down(&mut self) {
        self.feed(BeltInput::Session(Event::LinkDown));
        match self.link {
            Link::Up => {
                self.link = Link::Lost {
                    retry_in: self.retry_delay(),
                    attempt: 1,
                };
            }
            Link::Connecting { attempt } if attempt > 0 => {
                self.link = Link::Lost {
                    retry_in: self.retry_delay(),
                    attempt: attempt.saturating_add(1),
                };
            }
            Link::Connecting { .. } => self.connect_failed("the link closed while connecting"),
            Link::Idle | Link::Lost { .. } => {}
        }
    }

    // --- heart-rate sensor -------------------------------------------------------------------

    /// The sensors the user can connect: those the scan found, the saved ones, and the
    /// simulated one while the feature `simulated-treadmill` is on. Only a tap connects one:
    /// neither a scan nor the start of the app connects a sensor by itself.
    fn sensor_offered(&self, id: &SensorId) -> Option<String> {
        match id {
            SensorId::Simulator => self
                .feature(Feature::SimulatedTreadmill)
                .then(|| "Simulated sensor".to_owned()),
            SensorId::Ble(key) => {
                let found = self
                    .found
                    .iter()
                    .find(|f| &f.id == key && f.kind == FoundKind::HeartRateSensor);
                let saved = self
                    .saved
                    .get(key)
                    .filter(|d| d.kind == FoundKind::HeartRateSensor);
                if found.is_none() && saved.is_none() {
                    return None;
                }
                Some(
                    found
                        .and_then(|f| f.name.clone())
                        .or_else(|| saved.map(|d| d.name.clone()).filter(|n| !n.is_empty()))
                        .unwrap_or_else(|| "Heart-rate sensor".to_owned()),
                )
            }
        }
    }

    /// Connects a sensor the user picked, and remembers it.
    fn connect_sensor(&mut self, id: SensorId) {
        if !self.settings.heart_rate_sensors {
            return;
        }
        let Some(name) = self.sensor_offered(&id) else {
            return;
        };
        self.sensor_note = None;
        self.journal.sensor_connecting(&name);
        self.sensor.connect(id.clone(), &name, &mut self.out);
        if self.settings.hr_sensor.as_deref() != Some(id.key()) {
            self.settings.hr_sensor = Some(id.key().to_owned());
            self.save();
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
                    self.journal
                        .connecting(&self.device_note(&device), &attempt);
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
        self.transfer_tick(elapsed);
        self.history.replay_tick(elapsed);
        self.feed(BeltInput::Session(Event::Elapsed(elapsed)));
        self.since_data = self.since_data.map(|age| age.saturating_add(elapsed));
        self.reconnect_due(elapsed);
        self.sensor.tick(elapsed, &mut self.out);
        self.check.tick(elapsed);
        self.update_tick(elapsed);
        if let Closing::Stopping { waited, limit } = self.closing {
            self.closing = Closing::Stopping {
                waited: waited.saturating_add(elapsed),
                limit,
            };
        }
        if let Some(run) = &mut self.run
            && let Some(console) = &mut run.console
        {
            console.age = console.age.saturating_add(elapsed);
            if console.age >= toasts::BASE_LIFETIME {
                run.console = None;
            }
        }
        let running = self.belt.machine().belt_running();
        if let Some(run) = &mut self.run {
            run.start_asked = run
                .start_asked
                .map(|age| age.saturating_add(elapsed))
                .filter(|&age| !running && age < START_WAIT);
        }
        if let Some(leaving) = &mut self.leaving {
            leaving.waited = leaving.waited.saturating_add(elapsed);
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
            if run.recorder.is_paused() && !elapsed.is_zero() {
                let at = run.recorder.summary().active_time;
                match run.pauses.last_mut() {
                    Some(pause) if pause.at == at => {
                        pause.length = pause.length.saturating_add(elapsed);
                    }
                    _ => run.pauses.push(history::Pause {
                        at,
                        length: elapsed,
                    }),
                }
            }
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
        self.foot_pod_tick(elapsed);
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

    /// The zone of the current heart rate, 1 to 5, while heart-rate zones are in use.
    fn hr_zone(&self) -> Option<usize> {
        if !self.settings.zones_on() {
            return None;
        }
        self.heart_rate()
            .and_then(|bpm| self.settings.hr_zones.zone_of(bpm))
    }

    /// The link is up and the write gate is open: the app can act on the belt.
    fn link_ok(&self) -> bool {
        self.link == Link::Up
            && self.session_ready()
            && (self.belt.gate() == GateState::Open || self.takes_no_commands())
    }

    /// The machine on this link only sends data. After a reconnect there is nothing to confirm:
    /// no write is possible, whatever the answer. The gate itself stays closed, so should the
    /// machine take commands later on this link, the confirmation is asked for then.
    fn takes_no_commands(&self) -> bool {
        self.belt.mode() == Some(fennecpace_core::control::belt::ProductMode::Coach)
            && !self.belt.can_stop_or_slow()
    }

    fn timers_should_run(&self) -> bool {
        let Some(run) = &self.run else {
            return false;
        };
        (run.riding || (self.link_ok() && self.belt.machine().belt_running()))
            && !run.held_by_user
            && !run.stopping
            && run.workout.as_ref().is_none_or(|w| w.confirmed)
    }

    /// Ends the time in which a dropout hides the belt: the run carries on, or the machine said
    /// something else and the user is asked.
    fn settle_dropout(&mut self) {
        let known = self.link == Link::Up
            && self.session_ready()
            && (self.belt.gate() == GateState::Open || !self.belt.may_carry_on());
        if let Some(run) = &mut self.run
            && run.riding
            && known
        {
            run.riding = false;
            if self.belt.gate() != GateState::Open
                && let Some(w) = &mut run.workout
            {
                // The question proposes the current step's speed, never a led one.
                w.engine.cancel_lead();
            }
        }
    }

    /// Starts, holds or releases the recorder and the engine to match [`Self::timers_should_run`].
    fn sync_timers(&mut self) {
        self.settle_dropout();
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
            run.voice.engine_events(&events, self.settings.units);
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
                    let asked = self.journal.scope(&IntentSource::Workout);
                    self.stop();
                    self.journal.scope(&asked);
                }
                EngineEvent::StepStarted(info) => {
                    self.journal.step(&info);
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
        if self.link == Link::Up && self.session_ready() {
            let beyond_control = !self.belt.can_stop_or_slow();
            if let Some(run) = &mut self.run {
                run.beyond_control = beyond_control;
            }
        }
        if self.belt_reported_stopped()
            && let Some(finished) = &mut self.finished
        {
            finished.belt_may_move = false;
        }
        self.sync_timers();
        self.push_targets();
        // A stop that still waits for the machine's first report after a reconnect is not
        // over, and one that expired did not stop anything: "no speed reported yet" is not
        // "the belt stands".
        let finished = self.run.as_ref().is_some_and(|run| {
            run.stopping
                && self.link == Link::Up
                && self.session_ready()
                && !(self.belt.machine().belt_moving() && self.check.waits_for_standstill())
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
        // The app has no way left to stop or slow this machine: only the user can. The run does
        // not wait for that. A close and a control test end their run themselves.
        let beyond_control = self.closing == Closing::No
            && !self.check.is_testing()
            && self.link == Link::Up
            && self.session_ready()
            && self.belt.stop_state() == StopState::Idle
            && !self.belt.can_stop_or_slow()
            && self.run.as_ref().is_some_and(|run| run.stopping);
        if finished || expired || beyond_control {
            self.finish_run(true);
        }
        self.settle_close();
        self.poll_check();
        self.update_cues();
        self.learn_machine();
        self.foot_pod_settle();
        if self.journal.is_on() {
            // The facts borrow the model, so the journal steps out for the call.
            let mut journal = std::mem::take(&mut self.journal);
            journal.observe(&self.journal_facts());
            self.journal = journal;
        }
    }

    // --- session log -----------------------------------------------------------------------

    /// The facts the journal looks at after an input. Reads only.
    fn journal_facts(&self) -> journal::Facts<'_> {
        use fennecpace_scan::runlog::RunKind;
        let link_ok = self.link_ok();
        let run = self.run.as_ref().map(|run| journal::RunFacts {
            kind: if self.check.is_testing() {
                RunKind::Check
            } else if run.workout.is_some() {
                RunKind::Workout
            } else {
                RunKind::Free
            },
            workout: run
                .workout
                .as_ref()
                .map(|w| (w.workout.name.as_str(), &w.engine)),
            confirmed: run.workout.as_ref().is_none_or(|w| w.confirmed),
            stopping: run.stopping,
            completed: run.workout.as_ref().is_some_and(|w| {
                w.engine.phase() == EnginePhase::Finished(FinishReason::Completed)
            }),
        });
        let phase = match &self.run {
            None => "idle",
            Some(run) if run.stopping => "stopping",
            Some(run) if run.workout.as_ref().is_some_and(|w| !w.confirmed) => "start_sheet",
            Some(_) if !link_ok => "link_lost",
            Some(run) if run.held_by_user => "paused",
            Some(run) if run.timers_running => "running",
            Some(_) => "waiting",
        };
        let machine = self.belt.machine();
        journal::Facts {
            gate: self.belt.gate(),
            stop: self.belt.stop_state(),
            stop_expired: self.belt.stop_expired(),
            link_up: self.link == Link::Up,
            link_ok,
            lost: match self.link {
                Link::Lost { retry_in, attempt } => Some((attempt, retry_in)),
                Link::Idle | Link::Connecting { .. } | Link::Up => None,
            },
            cap_speed: self.settings.cap_speed,
            cap_incline: self.settings.cap_incline,
            ramp_rate: self.live_ramp_rate(),
            gentle_stop: if self.settings.gentle_stop {
                self.settings.gentle_stop_speed
            } else {
                0
            },
            imperial: self.settings.units == Units::Imperial,
            flags: Feature::ALL
                .iter()
                .enumerate()
                .filter(|(_, f)| self.feature(**f))
                .fold(0, |mask, (i, _)| mask | (1 << i)),
            capabilities: self.capabilities,
            mode: self.belt.mode(),
            control: self.belt.control(),
            run,
            speed: machine.measured_speed().map(Speed::centi_kmh),
            incline: machine.measured_incline().map(Incline::deci_percent),
            heart_rate: self.heart_rate(),
            // Through the one place that names the source, not a further read of the sensor.
            heart_rate_from_sensor: self
                .heart_rate_source()
                .is_some_and(|source| source != "treadmill"),
            phase,
            timers_running: self.run.as_ref().is_some_and(|run| run.timers_running),
        }
    }

    // --- check my treadmill ---------------------------------------------------------------

    /// The belt as the control test's script may see it.
    fn belt_snapshot(&self) -> Belt {
        let machine = self.belt.machine();
        Belt {
            link_ok: self.link_ok(),
            in_control: self.belt.may_command(),
            granted: self.belt.control().is_usable(),
            refused: matches!(
                self.belt.control(),
                ControlState::Denied(fennecpace_ftms::session::NoControl::Refused(_))
            ),
            asking_control: self.belt.regaining_control(),
            link_idle: self.link == Link::Idle,
            running: machine.belt_running(),
            standing: self.belt.belt_stands(),
            stopping: self.belt.stop_state() != StopState::Idle,
            ramp_step: i32::from(self.belt.ramp().step.get()),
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

    /// What the belt controller would write on each axis once it may command the machine: caps and
    /// machine range applied.
    fn test_plan(&self) -> Plan {
        Plan {
            speed: self.belt.speed_bounds_with_control().map(|b| Bounds {
                low: i32::from(b.lowest().centi_kmh()),
                high: i32::from(b.highest().centi_kmh()),
                step: i32::from(b.limits().increment().get()),
            }),
            incline: self.belt.incline_bounds_with_control().map(|b| Bounds {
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
        let testing = self.check.is_testing();
        let wishes = self.check.poll(&self.belt_snapshot(), self.test_plan());
        self.grant(wishes);
        if testing && !self.check.is_testing() {
            self.learn_control();
        }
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
        let asked = self.journal.scope(&IntentSource::Check);
        if let Some(habits) = self.check.habits() {
            self.belt.set_habits(habits);
        }
        if !matches!(ask, Ask::Pace { .. }) {
            let _none = self.belt.probe_spacing(None);
        }
        match ask {
            Ask::Start => self.intent_to_belt(Intent::Start),
            Ask::Speed(value) => self.intent_to_belt(Intent::SetSpeed(speed_of(i64::from(value)))),
            Ask::Incline(value) => {
                self.intent_to_belt(Intent::SetIncline(incline_of(i64::from(value))));
            }
            Ask::Pause => self.intent_to_belt(Intent::Pause),
            Ask::Control => self.intent_to_belt(Intent::RequestControl),
            Ask::Pace { ms, goal } => {
                let spacing = Duration::from_millis(u64::from(ms));
                if self.belt.probe_spacing(Some(spacing)).is_some() {
                    self.intent_to_belt(Intent::SetSpeed(speed_of(i64::from(goal))));
                } else {
                    self.check.belt_event(&BeltEvent::NotSent {
                        kind: Kind::Speed,
                        why: "Faster than your ramp, so the app never needs it.".to_owned(),
                    });
                }
            }
            Ask::Reset => self.intent_to_belt(Intent::Reset),
            // The test goes on, and so does its run.
            Ask::Halt => self.intent_to_belt(Intent::Stop),
            Ask::Finish => self.finish_run(false),
            Ask::Stop => self.stop(),
        }
        self.journal.scope(&asked);
    }

    /// The device with this UI key, if the check may be run on it: the simulator while its
    /// feature is on, or a treadmill of the last scan. With its name.
    fn checkable(&self, key: &str) -> Option<(DeviceId, String)> {
        if key == types::SIMULATOR_KEY {
            return self
                .feature(Feature::SimulatedTreadmill)
                .then(|| (DeviceId::Simulator, "Simulated treadmill".to_owned()));
        }
        let found = self
            .found
            .iter()
            .find(|f| f.id == key && f.kind == FoundKind::Treadmill);
        let saved = self
            .saved
            .get(key)
            .filter(|d| d.kind == FoundKind::Treadmill);
        if found.is_none() && saved.is_none() {
            return None;
        }
        let name = found
            .and_then(|f| f.name.clone())
            .or_else(|| saved.map(|d| d.name.clone()).filter(|n| !n.is_empty()))
            .unwrap_or_else(|| "Treadmill".to_owned());
        Some((DeviceId::Ble(key.to_owned()), name))
    }

    /// Forgets a saved device. Not while it is connected or connecting: Disconnect first.
    /// A forgotten sensor is no longer the stored one either.
    fn forget(&mut self, id: &str) {
        let busy = (self.device.as_ref().is_some_and(|d| d.key() == id) && self.link != Link::Idle)
            || self
                .sensor
                .wanted()
                .is_some_and(|w| w.key() == id && !self.sensor.is_idle());
        let Some(key) = self.saved_for(id).map(|d| d.id.clone()) else {
            return;
        };
        if busy || !self.saved.forget(&key) {
            return;
        }
        self.save_devices();
        if self
            .settings
            .hr_sensor
            .as_deref()
            .is_some_and(|k| k == id || k == key)
        {
            self.settings.hr_sensor = None;
            self.save();
        }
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
            UiIntent::CloseCheck => {
                self.keep_check_report();
                self.check.close()
            }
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
            UiIntent::AnswerControlTest(yes) => {
                let wish = self.check.answer_test(yes);
                if let Some(habits) = self.check.habits() {
                    self.belt.set_habits(habits);
                }
                wish.into_iter().collect()
            }
            UiIntent::AllowDespiteRefusal(allowed) => {
                self.allow_despite_refusal(allowed);
                return;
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
                if wish.is_some() {
                    // Another simulated machine: nothing found on the last one holds.
                    self.sim_facts = None;
                }
                wish.into_iter().collect()
            }
            _ => return,
        };
        self.grant(wishes);
    }

    /// Stops the speech when voice cues were on and no longer are; gets it ready when they
    /// were off and now are.
    fn follow_voice_switch(&mut self, was_on: bool) {
        match (was_on, self.voice_on()) {
            (true, false) => self.out.push(Command::StopSpeech),
            (false, true) => self.out.push(Command::PrepareSpeech),
            _ => {}
        }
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
        let voice_on = self.voice_on();
        let chosen = self.settings.voice_messages;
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
        let sounded = run.cues.update_sounded(&input);
        if sounded.is_some_and(|s| s.cue == Cue::Warning) {
            run.voice.warning(match run.console {
                Some(notice) if ready => voice::Warning::Console(notice.axis),
                _ => voice::Warning::LinkLost,
            });
        }
        // Said only when voice cues are on and the sentence's category is chosen; otherwise
        // dropped, never kept for later.
        let speech = run.voice.take(&chosen).filter(|_| voice_on);
        if let Some(cue) = voice::tone_beside_voice(sounded, speech.is_some()) {
            self.out.push(Command::PlayCue(cue, volume));
        }
        if let Some(text) = speech {
            self.out.push(Command::Speak(text, volume));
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
                self.stop_belt();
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

    /// The app goes away and nobody can be asked: see "Leaving without a question" above.
    fn leave_unattended(&mut self) {
        if self.leaving.is_some() || matches!(self.closing, Closing::Done(_)) {
            return;
        }
        if self.run.is_none() {
            self.closing = Closing::Done(CloseOutcome::NoRun);
            return;
        }
        // A stop already under way is left alone: a second Stop would cut its ramp short.
        let under_way = self.run.as_ref().is_some_and(|run| run.stopping)
            && self.belt.stop_state() != StopState::Idle;
        if !under_way {
            self.stop_belt();
        }
        self.closing = Closing::Stopping {
            waited: Duration::ZERO,
            limit: LEAVE_WAIT,
        };
        self.leaving = Some(Leaving {
            waited: Duration::ZERO,
            hurried: false,
            reached: false,
        });
    }

    /// Moves an unattended close on after every input.
    fn settle_leaving(&mut self, mut leaving: Leaving) {
        let reachable = self.belt.can_stop_or_slow();
        leaving.reached |= reachable;
        if self.run.is_none() {
            self.closing = Closing::Done(CloseOutcome::BeltStopped);
        } else if leaving.waited >= LEAVE_WAIT {
            self.finish_run(true);
            self.closing = Closing::Done(if leaving.reached {
                CloseOutcome::TimedOut
            } else {
                CloseOutcome::NothingSent
            });
        } else if reachable && self.belt.stop_state() == StopState::Idle {
            // The app has done what it can and the belt still moves.
            self.finish_run(true);
            self.closing = Closing::Done(CloseOutcome::SlowedOnly);
        } else if reachable && !leaving.hurried && leaving.waited >= LEAVE_HURRY {
            leaving.hurried = true;
            self.intent_to_belt(Intent::StopNow);
        }
        self.leaving = Some(leaving);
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
        if let (Some(leaving), Closing::Stopping { .. }) = (self.leaving, self.closing) {
            self.settle_leaving(leaving);
            return;
        }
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
        let asked = self.journal.scope(&IntentSource::Workout);
        for intent in intents {
            self.intent_to_belt(intent);
        }
        self.journal.scope(&asked);
    }

    // --- runs -----------------------------------------------------------------------------

    fn new_run(&self, workout: Option<WorkoutRun>) -> RunState {
        RunState {
            recorder: Recorder::new(self.settings.recorder_config(workout.is_some())),
            workout,
            held_by_user: false,
            stopping: false,
            stop_confirmed: false,
            beyond_control: false,
            flash: LapFlash::default(),
            console: None,
            console_labels: (None, None),
            link_lost: Duration::ZERO,
            riding: false,
            start_asked: None,
            started_at: self.now,
            utc_offset: self.utc_offset,
            simulated: self.device == Some(DeviceId::Simulator),
            timers_running: false,
            chart: Chart::default(),
            cues: CueTracker::new(),
            voice: voice::Voice::new(),
            cue_elapsed: Duration::ZERO,
            pauses: Vec::new(),
        }
    }

    fn start_free_run(&mut self) {
        if self.safety.due || self.run.is_some() || !self.session_ready() || self.link != Link::Up {
            return;
        }
        self.notice = None;
        self.start_wanted = false;
        self.run = Some(self.new_run(None));
    }

    /// The machine's speed step as it reports it: how close to a target the belt can be
    /// expected to get. Not a grid for targets, see [`EXACT_SPEED`].
    fn speed_increment(&self) -> Speed {
        self.speed_range().map_or(PREVIEW_INCREMENT, |range| {
            Speed::from_centi_kmh(range.increment())
        })
    }

    fn start_selected(&mut self) {
        if self.safety.due || self.run.is_some() {
            return;
        }
        if !self.session_ready() || self.link != Link::Up {
            // Nothing to run on: show where to connect, and keep the workout on offer there.
            self.start_wanted = self.catalogue.shown().is_some_and(|w| w.validate().is_ok());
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
            speed_increment: EXACT_SPEED,
            ramp_lead: self.ramp_lead(),
            ..EngineConfig::default()
        };
        let Ok(engine) = Engine::new(&workout, PaceTable::new(), config, TodayOffset::NONE) else {
            return;
        };
        self.notice = None;
        self.start_wanted = false;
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

    /// Confirms the start sheet. A workout that asks for more than the user's limits is
    /// confirmed like any other: the belt controller holds every target at the lower of the
    /// limit and the machine's maximum, and the sheet has said so.
    fn confirm_start(&mut self) {
        if self.belt.gate() != GateState::Open || !self.session_ready() {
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
    /// every state, run or not. The run does not wait for a belt the app has no hold on: see
    /// [`Self::stop_is_up_to_the_user`].
    fn stop(&mut self) {
        let again = self.run.as_ref().is_some_and(|run| run.stopping);
        self.stop_belt();
        if self.stop_is_up_to_the_user(again) {
            self.finish_run(true);
        }
    }

    /// The Stop itself. Closing the window uses it directly: there the close decides when the
    /// run ends.
    fn stop_belt(&mut self) {
        let mut last_lap = None;
        let voice_on = self.voice_on();
        if let Some(run) = &mut self.run {
            run.stopping = true;
            // Whatever is still being said is out of date once the run stops. The end of a
            // completed workout is said after this (the cue update follows).
            if voice_on {
                self.out.push(Command::StopSpeech);
            }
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

    /// Whether the run ends with this Stop although the belt may still move, because waiting
    /// for the app's own stop leads nowhere. Only the console or the safety key stops the belt
    /// then, and the summary says so ([`FinishedRun::belt_may_move`]). `again`: Stop was asked
    /// for before in this run.
    ///
    /// - The app can neither stop nor slow the machine: at once, link or no link. (With the
    ///   link up [`Self::settle`] does it, as a machine may first have to refuse the Stop.)
    /// - It could only slow the belt, or the machine went silent: with the second Stop.
    ///
    /// The Stop went to the belt controller before this, which carries on with whatever it can
    /// still send. A control test is never cut short here: its script ends it.
    fn stop_is_up_to_the_user(&self, again: bool) -> bool {
        if self.check.is_testing() {
            return false;
        }
        let Some(run) = &self.run else {
            return false;
        };
        if self.link != Link::Up || !self.session_ready() {
            return run.beyond_control;
        }
        let idle = self.belt.stop_state() == StopState::Idle;
        let silent = self.since_data.is_none_or(|age| age > DATA_STALE_AFTER);
        again && (idle || silent)
    }

    /// Whether the machine says that the belt stands (or is coming to a stop).
    fn belt_reported_stopped(&self) -> bool {
        let machine = self.belt.machine();
        self.link == Link::Up
            && self.session_ready()
            && machine.measured_speed().is_some()
            && !machine.belt_running()
    }

    /// Asks the store for the selected run's series if it is not in memory yet.
    fn want_series(&mut self) {
        if let Some(id) = self.history.want_series() {
            self.out.push(Command::LoadRunSeries(id));
        }
    }

    /// Ends the run; saves it if `save` and anything was recorded.
    ///
    /// A saved run then has its summary on screen ([`view::FinishedView`]) until
    /// [`UiIntent::FinishRun`] or [`UiIntent::DiscardRun`]: no run is open meanwhile, nothing is
    /// sent to the belt, and no new run starts. The run is in the store from here on, so the
    /// app going away on the summary loses nothing. A run with nothing recorded, the run of a
    /// control test, and a run ended by closing the window have no summary.
    fn finish_run(&mut self, save: bool) {
        let Some(run) = self.run.take() else {
            return;
        };
        let belt_may_move = !run.stop_confirmed && !self.belt_reported_stopped();
        // Without a run nothing carries on when the link comes back.
        self.belt.ask_before_resuming();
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
        let plan = run.workout.as_ref().map(|w| {
            let bars = workouts::profile(&w.workout, EXACT_SPEED);
            let snapshot = w.engine.snapshot();
            FinishedPlan {
                peak: bars.iter().map(|b| b.speed).max().unwrap_or(0),
                bars,
                steps_done: snapshot.steps_done,
                steps: snapshot.total_steps,
                completed: w.engine.phase() == EnginePhase::Finished(FinishReason::Completed),
            }
        });
        let stored_plan = run.workout.as_ref().map(|w| {
            let snapshot = w.engine.snapshot();
            history::RunPlan {
                blocks: w.workout.blocks.clone(),
                steps_done: snapshot.steps_done,
                steps: snapshot.total_steps,
                completed: w.engine.phase() == EnginePhase::Finished(FinishReason::Completed),
            }
        });
        let data = self.last_data.as_ref();
        let kcal = data.and_then(|d| d.energy).map(|e| u32::from(e.total));
        let ascent_m = data
            .and_then(|d| d.elevation_gain)
            .map(|e| u32::from(e.positive) / 10);
        let record = run.recorder.finish(id, self.now, workout_id);
        let stored = StoredRun::new(
            record,
            RunFacts {
                start: run.started_at,
                utc_offset: run.utc_offset,
                name,
                simulated: run.simulated,
                ascent_m,
                kcal,
                link_lost: run.link_lost,
                pauses: run.pauses,
                plan: stored_plan,
            },
        );
        self.out.push(Command::SaveRun(Box::new(stored.clone())));
        // The store drops the oldest file beyond the bound itself, after saving.
        let _dropped = self.history.add(stored);
        if self.closing == Closing::No {
            // The run is saved; its summary stays on screen until Finish or Discard. Being
            // closed or killed there loses nothing.
            self.finished = Some(FinishedRun {
                id,
                plan,
                belt_may_move,
            });
        } else {
            // The window is closing: nobody is there to read a summary.
            self.navigate(Page::History);
        }
    }

    /// A run file handed to the app from outside ("Open with", a double click): read as if
    /// picked with "Import run", or refused with a notice and let go. Nothing is read during
    /// a run.
    pub(in crate::model) fn run_file_opened(&mut self, file: crate::backup::pick::PickedFile) {
        let refused = self
            .run
            .is_some()
            .then_some("Finish your run first, then open the file again.");
        match refused {
            Some(why) => {
                if file.copy {
                    self.out.push(Command::DiscardWorkoutFile(file.path));
                }
                self.toasts.push(
                    ToastKey::RunFile,
                    "Run not imported",
                    why,
                    ToastTone::Warning,
                );
            }
            None => self.out.push(Command::OpenRunFile {
                path: file.path,
                name: file.name,
                copy: file.copy,
            }),
        }
    }

    /// A picked run file was read: its run goes into the History and its store, selected; a
    /// run that is listed already, or a file that is no run, is said and changes nothing.
    fn run_file_read(&mut self, read: Result<Box<StoredRun>, String>) {
        let (title, text, tone) = match read {
            Err(why) => ("Run not imported".to_owned(), why, ToastTone::Warning),
            Ok(run) => {
                let name = run.info.name.clone();
                let date = local_time::date(run.info.start, run.info.utc_offset);
                let id = run.info.id;
                match self.history.import((*run).clone()) {
                    Err(()) => (
                        "Run not imported".to_owned(),
                        format!("{name} of {date} is in your History already."),
                        ToastTone::Warning,
                    ),
                    // Older than everything a full History holds: it would be dropped at once.
                    Ok(Some(dropped)) if dropped == id => (
                        "Run not imported".to_owned(),
                        format!(
                            "{name} of {date} is older than the {} runs the History keeps.",
                            history::MAX_RUNS
                        ),
                        ToastTone::Warning,
                    ),
                    Ok(_) => {
                        self.out.push(Command::SaveRun(run));
                        self.want_series();
                        (
                            "Run imported".to_owned(),
                            format!("{name} of {date}."),
                            ToastTone::Info,
                        )
                    }
                }
            }
        };
        self.toasts.push(ToastKey::RunFile, &title, &text, tone);
    }

    /// Selects the finished run in the history, where the export reads the selected run.
    fn select_finished(&mut self) -> bool {
        let Some(index) = self
            .finished
            .as_ref()
            .and_then(|f| self.history.index_of(f.id))
        else {
            return false;
        };
        self.history.select(view::int(index));
        true
    }

    /// Finish on the summary: the run is saved already, so this only closes the summary, back
    /// to the page the run was started from. With the setting on, the FIT file is exported
    /// the way the History exports it.
    fn finish_summary(&mut self) {
        if self.finished.is_none() {
            return;
        }
        let selected = self.select_finished();
        self.finished = None;
        self.history.dismiss_export();
        if selected
            && self.settings.export_fit_on_finish
            && let Some((info, samples)) = self.history.start_export()
        {
            self.finish_export = true;
            self.out.push(Command::ExportRun {
                info: Box::new(info),
                samples,
                format: RunFormat::Fit,
                ask: false,
            });
        }
    }

    /// Discard on the summary: the saved run is deleted for good, with no undo, and the
    /// summary closes.
    fn discard_summary(&mut self) {
        let Some(finished) = self.finished.take() else {
            return;
        };
        self.history.dismiss_export();
        if let Some(index) = self.history.index_of(finished.id) {
            // An undo left from the History goes first: the store keeps one deleted run.
            if self.history.dismiss_undo() {
                self.out.push(Command::ForgetDeletedRun);
            }
            if let Some(id) = self.history.delete(view::int(index)) {
                self.out.push(Command::DeleteRun(id));
                self.history.dismiss_undo();
                self.out.push(Command::ForgetDeletedRun);
            }
        }
    }

    // --- intents --------------------------------------------------------------------------

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per UI callback; each arm is a call or a guard"
    )]
    fn intent(&mut self, intent: UiIntent) {
        // The safety notice covers the whole app: only what it allows gets through, so nothing
        // can connect, start or change while it is up (Stop always does).
        if self.safety.due && !safety_notice::allowed(&intent) {
            return;
        }
        match intent {
            UiIntent::AgreeSafetyNotice => self.agree_safety_notice(),
            UiIntent::StartScan => {
                if !self.scanning {
                    self.scanning = true;
                    self.scan_message.clear();
                    self.journal.scan_started();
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
            UiIntent::Connect(id) => match self
                .found
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.kind)
                .or_else(|| self.saved.get(&id).map(|d| d.kind))
            {
                Some(FoundKind::Treadmill) => self.connect(DeviceId::Ble(id)),
                Some(FoundKind::HeartRateSensor) => self.connect_sensor(SensorId::Ble(id)),
                None if id == sensor::SIM_SENSOR_KEY => self.connect_sensor(SensorId::Simulator),
                None => {}
            },
            UiIntent::ForgetDevice(id) => self.forget(&id),
            UiIntent::ConnectSimulator => {
                if self.feature(Feature::SimulatedTreadmill) {
                    self.connect(DeviceId::Simulator);
                }
            }
            // The card's action slot says "Cancel" while it connects.
            UiIntent::Disconnect(key)
                if self.treadmill_cancellable(&key) || self.sensor_cancellable(&key) =>
            {
                self.cancel_connect(&key);
            }
            UiIntent::Disconnect(key) => {
                if self.sensor.disconnect(&key, &mut self.out) {
                    // The user let it go: it is no longer the stored sensor. Its saved
                    // entry stays, with its one-tap connect.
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
                // A new run starts only after the summary of the last one was left.
                if !self.check.is_open() && self.finished.is_none() {
                    self.start_free_run();
                }
            }
            UiIntent::RequestSpeed(value) => {
                if self.can_request() {
                    self.intent_to_belt(Intent::SetSpeed(speed_of(self.machine_speed(value))));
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
                    let next = if self.counts_in_miles() {
                        miles::stepped(base, delta)
                    } else if self.settings.units == Units::Imperial {
                        let step = self.speed_range().map_or(0, |range| range.increment());
                        miles::stepped_on_display(base, delta, step)
                    } else {
                        i64::from(base).saturating_add(i64::from(delta))
                    };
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
            UiIntent::StartBelt => {
                if self.can_start_belt()
                    && let Some(run) = &mut self.run
                    && run.start_asked.is_none()
                {
                    run.start_asked = Some(Duration::ZERO);
                    self.notice = None;
                    self.intent_to_belt(Intent::Start);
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
            UiIntent::CancelWantedStart => self.start_wanted = false,
            UiIntent::StartSelected => {
                if !self.check.is_open() && self.finished.is_none() {
                    self.leave_workout(Leave::Start);
                }
            }
            UiIntent::SelectRun(index) => {
                self.history.select(index);
                self.want_series();
            }
            UiIntent::DeleteRun(index) => {
                if let Some(id) = self.history.delete(index) {
                    self.out.push(Command::DeleteRun(id));
                    self.want_series();
                }
            }
            UiIntent::UndoDeleteRun => {
                if let Some(id) = self.history.undo_delete() {
                    self.out.push(Command::RestoreRun(id));
                    self.want_series();
                }
            }
            UiIntent::DismissRunUndo => {
                if self.history.dismiss_undo() {
                    self.out.push(Command::ForgetDeletedRun);
                }
            }
            UiIntent::DeleteAllRuns => {
                if self.history.delete_all() {
                    self.out.push(Command::DeleteAllRuns);
                }
            }
            UiIntent::SetUnits(units) => {
                self.settings.units = units;
                self.save();
            }
            UiIntent::SetAutoLap(choice) => {
                self.settings.auto_lap = choice;
                self.save();
            }
            UiIntent::SetProfileCollapsed(on) => {
                if self.settings.workout_profile_collapsed != on {
                    self.settings.workout_profile_collapsed = on;
                    self.save();
                }
            }
            // Zones need heart-rate sensors: switching them on is refused while sensors are
            // off (Settings shows the switch disabled). Switching sensors off keeps the
            // zones' choice; they are out of use until sensors are back on.
            UiIntent::SetOption(SettingKey::HeartRateZones, true)
                if !self.settings.heart_rate_sensors => {}
            // Switching off a cue that warns of a lost link asks first (see `SafetyMute`).
            UiIntent::SetOption(SettingKey::VoiceCues, false)
                if self.voice_on() && self.settings.voice_messages.connection_lost =>
            {
                self.mute_pending = Some(voice::SafetyMute::VoiceCues);
            }
            UiIntent::SetVoiceMessage(index, false)
                if voice::VoiceCategory::from_index(index)
                    == Some(voice::VoiceCategory::ConnectionLost)
                    && self.settings.voice_messages.connection_lost =>
            {
                self.mute_pending = Some(voice::SafetyMute::ConnectionLost);
            }
            UiIntent::ConfirmMute => match self.mute_pending.take() {
                Some(voice::SafetyMute::VoiceCues) => {
                    let voice_was_on = self.voice_on();
                    self.settings.set_option(SettingKey::VoiceCues, false);
                    self.rebuild_belt_if_idle();
                    self.save();
                    self.follow_voice_switch(voice_was_on);
                }
                Some(voice::SafetyMute::ConnectionLost) => {
                    self.settings
                        .voice_messages
                        .set(voice::VoiceCategory::ConnectionLost, false);
                    self.save();
                }
                None => {}
            },
            UiIntent::KeepCue => self.mute_pending = None,
            UiIntent::SetOption(key, on) => {
                let voice_was_on = self.voice_on();
                self.settings.set_option(key, on);
                self.update_ramp_lead();
                self.rebuild_belt_if_idle();
                self.belt
                    .set_gentle_stop(self.settings.gentle_stop_config());
                self.save();
                self.follow_voice_switch(voice_was_on);
            }
            UiIntent::SetVoiceMessage(index, on) => {
                if let Some(category) = voice::VoiceCategory::from_index(index)
                    && self.settings.voice_messages.is_on(category) != on
                {
                    self.settings.voice_messages.set(category, on);
                    self.save();
                }
            }
            UiIntent::ChangeCapSpeed(delta) => self.change_cap_speed(delta),
            UiIntent::ChangeCapIncline(delta) => self.change_cap_incline(delta),
            UiIntent::SetRampPreset(index) => {
                if let Some(preset) = RampPreset::from_index(index) {
                    self.set_ramp_rate(preset.rate());
                }
            }
            UiIntent::ChangeHrMax(delta) => self.change_hr_zones(|z| z.change_max(delta)),
            UiIntent::ChangeHrZoneUpper(number, delta) => {
                self.change_hr_zones(|z| z.change_upper(number, delta));
            }
            UiIntent::ResetHrZones => self.change_hr_zones(zones::HrZones::reset),
            UiIntent::PaceZone(action, index, steps, text) => {
                self.pace_intent(action, index, steps, &text);
            }
            UiIntent::TypeValue(target, text) => self.type_value(target, &text),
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
            UiIntent::SetVoice(index) => self.set_voice(index),
            UiIntent::VoiceAction => self.voice_action(),
            UiIntent::TestVoice => {
                if self.voice_available {
                    self.out.push(Command::Speak(
                        voices::TEST_SENTENCE.to_owned(),
                        self.settings.volume,
                    ));
                }
            }
            UiIntent::SetFeature(key, on) if key == Feature::RunLog.key() => {
                self.set_record_logs(on);
            }
            UiIntent::SetFeature(key, on) => {
                if self.settings.set_feature(&key, on) {
                    self.save();
                }
            }
            UiIntent::Sim(op) => self.sim_op(op),
            UiIntent::SelectWorkout(_)
            | UiIntent::NewWorkout
            | UiIntent::ShowTemplates(_)
            | UiIntent::DuplicateWorkout(_)
            | UiIntent::RenameWorkout(..)
            | UiIntent::DeleteWorkout(_)
            | UiIntent::UndoDelete
            | UiIntent::DismissUndo
            | UiIntent::AddStep
            | UiIntent::AddRepeat
            | UiIntent::AddStepToRepeat(_)
            | UiIntent::AddRepeatToRepeat(_)
            | UiIntent::RemoveRow { .. }
            | UiIntent::MoveRow { .. }
            | UiIntent::SetStepKind { .. }
            | UiIntent::SetStepEnd { .. }
            | UiIntent::SetTargetMode { .. }
            | UiIntent::SetField { .. }
            | UiIntent::SetSkipLastRecovery(..)
            | UiIntent::PasteEdited(_)
            | UiIntent::PasteApply(_)
            | UiIntent::SaveWorkout
            | UiIntent::DiscardWorkout
            | UiIntent::KeepEditing
            | UiIntent::LeaveEditor
            | UiIntent::LeaveToPage(_) => self.workout_intent(intent),
            UiIntent::CheckDevice(_)
            | UiIntent::CancelCheck
            | UiIntent::CloseCheck
            | UiIntent::ExportCheck
            | UiIntent::StartControlTest
            | UiIntent::AnswerControlTest(_)
            | UiIntent::AllowDespiteRefusal(_)
            | UiIntent::ConfirmControlTest
            | UiIntent::CancelControlTest
            | UiIntent::SetCheckProfile(_) => self.check_intent(intent),
            UiIntent::CloseRequested => self.close_requested(),
            UiIntent::ConfirmClose => self.confirm_close(),
            UiIntent::LeaveUnattended => self.leave_unattended(),
            UiIntent::CancelClose => self.cancel_close(),
            UiIntent::SetRecordLogs(on) => self.set_record_logs(on),
            UiIntent::ExportDebug => self.export_debug(),
            UiIntent::SetCheckUpdates(on) => self.set_check_updates(on),
            UiIntent::CheckForUpdates => self.check_for_updates(),
            UiIntent::UpdateNow => self.update_now(),
            UiIntent::OpenReleasePage => self.open_release_page(),
            UiIntent::FinishRun => self.finish_summary(),
            UiIntent::DiscardRun => self.discard_summary(),
            UiIntent::ExportRun(format) => {
                // On the summary the export is of the run it shows.
                if self.finished.is_some() && !self.select_finished() {
                    return;
                }
                if let Some((info, samples)) = self.history.start_export() {
                    self.out.push(Command::ExportRun {
                        info: Box::new(info),
                        samples,
                        format,
                        ask: true,
                    });
                }
            }
            UiIntent::DismissRunExport => self.history.dismiss_export(),
            UiIntent::ImportRun => {
                // Nothing is read during a run: the History is not shown then either.
                if self.run.is_none() {
                    self.out.push(Command::FindRunFile);
                }
            }
            UiIntent::ReplayOpen => self.history.replay_open(),
            UiIntent::ReplayClose => self.history.replay_close(),
            UiIntent::ReplayPlay(on) => self.history.replay_play(on),
            UiIntent::ReplayRate(rate) => self.history.replay_rate(rate),
            UiIntent::ReplayRateStep(step) => self.history.replay_rate_step(step),
            UiIntent::ReplaySeek(second) => self.history.replay_seek(second),
            UiIntent::ExportData => {
                if self.data.idle() {
                    self.data.export_started();
                    self.out.push(Command::ExportData {
                        settings: Box::new(self.settings.clone()),
                        workouts: self.catalogue.saved().to_vec(),
                        devices: self.saved.list().to_vec(),
                    });
                }
            }
            UiIntent::ImportData => {
                if !self.data.import_available() || !self.data.idle() {
                    return;
                }
                if self.import_refused() {
                    self.data.refuse(data::REFUSED);
                } else {
                    self.data.finding();
                    self.out.push(Command::FindImport);
                }
            }
            UiIntent::ConfirmImport => {
                if self.import_refused() {
                    if self.data.cancel() {
                        self.out.push(Command::ForgetImport);
                    }
                    self.data.refuse(data::REFUSED);
                    self.transfer_import_answered(false);
                } else if self.data.confirm() {
                    self.out.push(Command::ApplyImport);
                    self.transfer_import_answered(true);
                }
            }
            UiIntent::CancelImport => {
                if self.data.cancel() {
                    self.out.push(Command::ForgetImport);
                    self.transfer_import_answered(false);
                }
            }
            UiIntent::ChooseImport(index) => {
                if self.import_refused() {
                    if self.data.cancel_choice() {
                        self.data.refuse(data::REFUSED);
                    }
                } else if let Some((path, name)) = self.data.choose(index) {
                    self.out.push(Command::OpenImport { path, name });
                }
            }
            UiIntent::CancelImportChoice => {
                self.data.cancel_choice();
            }
            UiIntent::SendToPhone
            | UiIntent::SendWorkouts
            | UiIntent::SendWhat(_)
            | UiIntent::SendPick(..)
            | UiIntent::SendPickAll(_)
            | UiIntent::MakeCodes
            | UiIntent::SendWithoutWorkouts
            | UiIntent::NextCode
            | UiIntent::PreviousCode
            | UiIntent::TurnCodes(_)
            | UiIntent::CloseSend
            | UiIntent::ReceiveData
            | UiIntent::OpenLink(_)
            | UiIntent::CloseReceive
            | UiIntent::ScanCodes
            | UiIntent::ScannedLink(_)
            | UiIntent::Scanner(_) => self.transfer_intent(intent),
            UiIntent::WorkoutShare(intent) => self.share_intent(intent),
            UiIntent::ChangeRampRate(delta) => self.change_ramp_rate(delta),
            UiIntent::ChangeGentleStopSpeed(delta) => self.change_gentle_stop_speed(delta),
            UiIntent::SwitchFootPod(on) => self.switch_foot_pod(on),
            UiIntent::RetryFootPod => self.retry_foot_pod(),
            UiIntent::QuickSpeed(_)
            | UiIntent::QuickIncline(_)
            | UiIntent::QuickSelect(..)
            | UiIntent::QuickEdit(..) => self.quick_intent(intent),
        }
    }

    /// The quick buttons: a tap, and the editor in Settings.
    fn quick_intent(&mut self, intent: UiIntent) {
        match intent {
            // A tap is the same request as any other: the belt controller clamps it. A locked
            // button (above the cap or the machine maximum) or a value not in the list sends
            // nothing.
            UiIntent::QuickSpeed(value) => {
                let listed = self
                    .settings
                    .quick_speeds
                    .iter()
                    .any(|&v| i32::from(v) == value);
                if listed && value <= i32::from(self.speed_ceiling()) {
                    self.intent(UiIntent::RequestSpeed(value));
                }
            }
            UiIntent::QuickIncline(value) => {
                let listed = self
                    .settings
                    .quick_inclines
                    .iter()
                    .any(|&v| i32::from(v) == value);
                if listed && value <= i32::from(self.incline_ceiling()) {
                    self.intent(UiIntent::RequestIncline(value));
                }
            }
            UiIntent::QuickSelect(axis, index) => {
                let len = self.quick_list(axis).len();
                if let Ok(index) = usize::try_from(index)
                    && index < len
                {
                    *self.quick_selected_mut(axis) = index;
                }
            }
            UiIntent::QuickEdit(axis, edit) => {
                let list = self.quick_list(axis);
                let selected = self.quick_selected(axis);
                let Some((next, chosen)) = quick::edit(axis, &list, selected, edit) else {
                    return;
                };
                match axis {
                    quick::QuickAxis::Speed => {
                        self.settings.quick_speeds =
                            next.iter().filter_map(|&v| u16::try_from(v).ok()).collect();
                    }
                    quick::QuickAxis::Incline => {
                        self.settings.quick_inclines =
                            next.iter().filter_map(|&v| i16::try_from(v).ok()).collect();
                    }
                }
                *self.quick_selected_mut(axis) = chosen;
                self.save();
            }
            _ => {}
        }
    }

    /// One quick list as stored, in `i32`.
    fn quick_list(&self, axis: quick::QuickAxis) -> Vec<i32> {
        match axis {
            quick::QuickAxis::Speed => self
                .settings
                .quick_speeds
                .iter()
                .copied()
                .map(i32::from)
                .collect(),
            quick::QuickAxis::Incline => self
                .settings
                .quick_inclines
                .iter()
                .copied()
                .map(i32::from)
                .collect(),
        }
    }

    /// The editor's selected place in one list, held inside it.
    fn quick_selected(&self, axis: quick::QuickAxis) -> usize {
        let selected = match axis {
            quick::QuickAxis::Speed => self.quick_selected.0,
            quick::QuickAxis::Incline => self.quick_selected.1,
        };
        selected.min(self.quick_list(axis).len().saturating_sub(1))
    }

    const fn quick_selected_mut(&mut self, axis: quick::QuickAxis) -> &mut usize {
        match axis {
            quick::QuickAxis::Speed => &mut self.quick_selected.0,
            quick::QuickAxis::Incline => &mut self.quick_selected.1,
        }
    }

    /// An import is refused while a treadmill is connected or connecting, or a run is open:
    /// it replaces the caps and the ramp rate the belt controller of that link works with.
    fn import_refused(&self) -> bool {
        self.link != Link::Idle || self.device.is_some() || self.run.is_some()
    }

    /// The driver read and checked a data file (picked, chosen or fetched), or says why
    /// there is none: the confirmation opens, unless an import is refused by now.
    fn import_ready(&mut self, preview: Result<data::Preview, String>) {
        self.data.ready(preview);
        if self.import_refused() {
            // Connected while the file was read: let it go.
            if self.data.cancel() {
                self.out.push(Command::ForgetImport);
            }
            self.data.refuse(data::REFUSED);
        }
    }

    /// A confirmed import was applied by the driver: its runs are stored. The settings and
    /// workouts are replaced, the saved devices merged, and all three stored.
    fn imported(&mut self, result: Result<Box<crate::backup::Imported>, String>) {
        if !self.data.applying() {
            return;
        }
        let imported = match result {
            Ok(imported) => *imported,
            Err(why) => {
                self.data.imported(Err(why));
                return;
            }
        };
        // Repaired again as every settings value that enters the model (see `App::new`); the
        // belt controller is rebuilt from them, as after a settings change with no link.
        // The agreement to the safety notice belongs to this device: the file's is ignored.
        let agreed = self.settings.safety_notice;
        let sensor = self.settings.hr_sensor.clone();
        let pin_app = self.settings.pin_app;
        let gentle_stop_speed = self.settings.gentle_stop_speed;
        let partial = imported.scope == crate::backup::Scope::SettingsAndWorkouts;
        self.settings = imported.settings.sanitized();
        self.settings.safety_notice = agreed;
        if partial {
            // The phone transfer's codes: this device's heart-rate sensor, its choice to pin
            // the app and its gentle stop speed stay, and its saved devices and runs are not
            // touched at all.
            self.settings.hr_sensor = sensor;
            self.settings.pin_app = pin_app;
            self.settings.gentle_stop_speed = gentle_stop_speed;
        }
        self.rebuild_belt_if_idle();
        self.belt
            .set_gentle_stop(self.settings.gentle_stop_config());
        self.update_ramp_lead();
        self.save();
        self.catalogue = Catalogue::new().with_saved(imported.workouts);
        self.sync_zones();
        self.save_workouts();
        if partial {
            self.data.imported(Ok(format!(
                "Imported the settings and {}. Runs and saved devices were not changed. Your \
                 previous settings were kept as a backup file.",
                match self.catalogue.saved().len() {
                    1 => "1 workout".to_owned(),
                    n => format!("{n} workouts"),
                }
            )));
            return;
        }
        let merged = crate::backup::merge_devices(self.saved.list(), &imported.devices);
        self.saved = merged;
        self.save_devices();
        let mut text = format!(
            "Imported {}. {} new {} added.",
            crate::backup::counts(
                self.catalogue.saved().len(),
                imported.devices.len(),
                imported.runs_in_file
            ),
            imported.runs_added,
            if imported.runs_added == 1 {
                "run"
            } else {
                "runs"
            }
        );
        if imported.runs_failed > 0 {
            text.push_str(&format!(" {} could not be stored.", imported.runs_failed));
        }
        text.push_str(" Your previous settings were kept as a backup file.");
        self.data.imported(Ok(text));
    }

    /// Something that leaves the workout being edited: done now without unsaved changes, else
    /// held until the user answers the prompt (see [`workouts`]).
    fn leave_workout(&mut self, leave: Leave) {
        if let Some(leave) = self.catalogue.leave(leave) {
            self.do_leave(leave);
        }
    }

    /// Does a leave once the draft is resolved.
    fn do_leave(&mut self, leave: Leave) {
        let c = &mut self.catalogue;
        match leave {
            Leave::Select(index) => c.select(index),
            Leave::NewWorkout => c.new_workout(),
            Leave::Duplicate(index) => c.duplicate(index),
            Leave::ShowTemplates => c.show_templates(true),
            Leave::UndoDelete => {
                if c.undo_delete() {
                    self.save_workouts();
                }
            }
            Leave::Back => self.editor_closed = self.editor_closed.wrapping_add(1),
            Leave::Page(page) => self.navigate(page),
            Leave::Start => self.start_selected(),
        }
    }

    /// The Workouts page: list, names, editor, paste. Edits change the draft only; Save
    /// stores it, delete and undo store at once. Edits of a template are ignored (the
    /// catalogue refuses them).
    fn workout_intent(&mut self, intent: UiIntent) {
        let units = self.settings.units;
        // Of these intents only a delete changes what is stored; the others return whether
        // the draft changed.
        let deletes = matches!(intent, UiIntent::DeleteWorkout(_));
        // A step's zone is chosen from the zone list, which the catalogue does not know.
        if let UiIntent::SetField {
            block,
            step,
            field: view::EditorField::Zone,
            text,
        } = &intent
        {
            if let Some(at) = row_ref(*block, *step) {
                self.set_step_zone(at, text);
            }
            return;
        }
        let c = &mut self.catalogue;
        let changed = match intent {
            UiIntent::SelectWorkout(index) => {
                self.leave_workout(Leave::Select(index));
                false
            }
            UiIntent::NewWorkout => {
                self.leave_workout(Leave::NewWorkout);
                false
            }
            UiIntent::ShowTemplates(true) => {
                self.leave_workout(Leave::ShowTemplates);
                false
            }
            UiIntent::ShowTemplates(false) => {
                c.show_templates(false);
                false
            }
            UiIntent::DuplicateWorkout(index) => {
                self.leave_workout(Leave::Duplicate(index));
                false
            }
            UiIntent::UndoDelete => {
                self.leave_workout(Leave::UndoDelete);
                false
            }
            UiIntent::LeaveEditor => {
                self.leave_workout(Leave::Back);
                false
            }
            UiIntent::LeaveToPage(page) => {
                self.leave_workout(Leave::Page(page));
                false
            }
            UiIntent::SaveWorkout => {
                if let Some(list) = c.save() {
                    self.out.push(Command::SaveWorkouts(list));
                }
                false
            }
            UiIntent::DiscardWorkout => {
                if let Some(leave) = c.discard() {
                    self.do_leave(leave);
                }
                false
            }
            UiIntent::KeepEditing => {
                c.keep_editing();
                false
            }
            UiIntent::RenameWorkout(index, name) => {
                c.rename(index, &name);
                false
            }
            UiIntent::DeleteWorkout(index) => c.delete(index),
            UiIntent::DismissUndo => {
                c.dismiss_undo();
                false
            }
            UiIntent::AddStep => c.edit_structure(editor::add_step),
            UiIntent::AddRepeat => c.edit_structure(editor::add_repeat),
            UiIntent::AddStepToRepeat(block) => match row_ref(block, -1) {
                Some(at) => c.edit_structure(|b| editor::add_step_to_repeat(b, at)),
                None => false,
            },
            UiIntent::AddRepeatToRepeat(block) => match row_ref(block, -1) {
                Some(at) => c.edit_structure(|b| editor::add_repeat_to_repeat(b, at)),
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
                Some(at) => c.set_skip_last_recovery(at, on),
                None => false,
            },
            UiIntent::PasteEdited(text) => {
                c.paste_edited(&text);
                false
            }
            UiIntent::PasteApply(text) => c.paste_apply(&text),
            _ => false,
        };
        if changed && deletes {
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

    /// Ramp rate: clamped to [`RAMP_RATE_RANGE`], stored, and applied to the live belt
    /// controller at once (its next ramp step uses it; it never jumps).
    /// Custom ramp rate: from the current rate snapped to its 0.1 km/h per second grid, by
    /// `delta`, held in [`RAMP_RATE_RANGE`].
    fn change_ramp_rate(&mut self, delta: i32) {
        let step = RAMP_RATE_STEP;
        let snapped = self.settings.ramp_rate.saturating_add(step / 2) / step * step;
        self.set_ramp_rate(step_u16(
            snapped,
            delta,
            RAMP_RATE_RANGE.0,
            RAMP_RATE_RANGE.1,
        ));
    }

    fn set_ramp_rate(&mut self, rate: u16) {
        let next = rate.clamp(RAMP_RATE_RANGE.0, RAMP_RATE_RANGE.1);
        if next == self.settings.ramp_rate {
            return;
        }
        self.settings.ramp_rate = next;
        self.intent_to_belt(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(next)));
        self.update_ramp_lead();
        self.save();
    }

    /// The speed the gentle stop slows to: by `delta`, held in [`GENTLE_STOP_SPEED_RANGE`],
    /// stored, and in force for the next Stop.
    fn change_gentle_stop_speed(&mut self, delta: i32) {
        let (low, high) = GENTLE_STOP_SPEED_RANGE;
        let next = step_u16(self.settings.gentle_stop_speed, delta, low, high);
        if next == self.settings.gentle_stop_speed {
            return;
        }
        self.settings.gentle_stop_speed = next;
        self.belt
            .set_gentle_stop(self.settings.gentle_stop_config());
        self.save();
    }

    /// The ramp lead for a workout, from the "Ramp lead" setting, the ramp rate and the highest
    /// speed the belt controller would write; `None` while the setting is off.
    fn ramp_lead(&self) -> Option<RampLead> {
        self.settings.ramp_lead.then(|| RampLead {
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

    /// Whether the screen that waits for the belt can start it: the run waits for nothing else,
    /// and the machine takes Start as far as known.
    fn can_start_belt(&self) -> bool {
        self.can_request()
            && self
                .run
                .as_ref()
                .is_some_and(|run| !run.stopping && !run.held_by_user)
            && !self.belt.machine().belt_running()
            && self.belt.can_start()
    }

    /// The Start asked for on the screen that waits for the belt is over, one way or the other.
    fn start_over(&mut self) {
        if let Some(run) = &mut self.run {
            run.start_asked = None;
        }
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

    /// The incline of a level deck, if the sheet that offers it outside a run is due: a Stop
    /// held during a link loss was carried out, and the belt controller offers to set the
    /// deck level once the reconnect is confirmed
    /// ([`fennecpace_core::control::belt::ReconnectOffer::level`]).
    ///
    /// Only with no run open (the run was ended and saved by then, and a run that is being
    /// stopped keeps its screen with Stop on it), the link up, that Stop over, and the belt
    /// stopped by the machine's word: it confirmed or reported the stop, or reports the belt
    /// standing. That is when the belt controller would write the incline at once. Not while
    /// the window is closing.
    pub(super) fn level_due(&self) -> Option<Incline> {
        let machine = self.belt.machine();
        let stopped =
            machine.motion() == Motion::Stopped || machine.measured_speed() == Some(Speed::ZERO);
        let due = self.run.is_none()
            && self.closing == Closing::No
            && self.link == Link::Up
            && self.session_ready()
            && self.belt.gate() == GateState::AwaitingConfirmation
            && self.belt.stop_state() == StopState::Idle
            && stopped;
        self.offer.filter(|_| due).and_then(|offer| offer.level)
    }

    fn answer_reconnect(&mut self, resume: bool) {
        if self.run.is_none() {
            // Outside a run there is one sheet to answer: the offer to set the deck level.
            // Either answer is the reconnect confirmation; only "Level the deck" sends
            // anything, and what it sends is the one line the sheet shows.
            if self.level_due().is_some() {
                let answer = Intent::ConfirmReconnect { resume };
                if let Some(offer) = self.offer.take() {
                    self.journal.level_answered(&offer, &answer);
                }
                self.intent_to_belt(answer);
            }
            return;
        }
        // Not while the belt is being stopped: the reconnect sheet is not shown then, and
        // there is nothing to resume.
        if self.run.as_ref().is_none_or(|run| run.stopping)
            || self.belt.gate() != GateState::AwaitingConfirmation
        {
            return;
        }
        if let Some(offer) = self.offer {
            self.journal
                .level_answered(&offer, &Intent::ConfirmReconnect { resume });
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

    /// Where the belt controller holds a target that asks for more, for the texts that say
    /// so: the lower of the user's limit and this machine's maximum.
    fn hold(&self) -> workouts::Hold {
        workouts::Hold::new(
            &self.settings.caps(),
            self.speed_range().map(|r| r.maximum()),
            self.incline_range().map(|r| r.maximum()),
        )
    }

    /// The machine's speed range, if it reported a usable one.
    fn speed_range(&self) -> Option<SpeedRange> {
        match self.capabilities?.speed_range {
            RangeReport::Valid(range) => Some(range),
            // Absent, invalid or malformed: nothing usable.
            _ => None,
        }
    }

    /// The machine counts in miles per hour, whatever unit the app displays.
    fn counts_in_miles(&self) -> bool {
        self.speed_range()
            .is_some_and(|range| miles::counts_in_miles(&range))
    }

    /// The speed to request for one the user asked for, 0.01 km/h: the nearest the machine can
    /// show, if it counts in miles per hour, else as asked.
    fn machine_speed(&self, value: i32) -> i64 {
        if self.counts_in_miles() {
            miles::nearest(value, self.speed_ceiling())
        } else {
            i64::from(value)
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

    /// The whole of [`CAP_SPEED_RANGE`] can be set, with or without a machine and whatever
    /// range it reports: the same person may run on a slower and on a faster treadmill.
    fn change_cap_speed(&mut self, delta: i32) {
        let (low, high) = CAP_SPEED_RANGE;
        self.settings.cap_speed = step_u16(self.settings.cap_speed, delta, low, high);
        self.apply_caps();
    }

    /// A value typed into a stepper. It is put on the stepper's step grid and into its range
    /// ([`typed`]), then handed to the handler of the stepper's buttons as the change from the
    /// value in force, so a typed value meets every limit a button press meets. Text without a
    /// number changes nothing.
    fn type_value(&mut self, target: typed::Target, text: &str) {
        use typed::{Scale, Target, stepper_value};
        let units = self.settings.units;
        match target {
            Target::CapSpeed => {
                let (low, high) = CAP_SPEED_RANGE;
                let step = i32::from(CAP_SPEED_STEP);
                let scale = Scale::speed(units);
                if let Some(v) = stepper_value(text, scale, step, low.into(), high.into()) {
                    self.change_cap_speed(v - i32::from(self.settings.cap_speed));
                }
            }
            Target::CapIncline => {
                let (low, high) = CAP_INCLINE_RANGE;
                let step = i32::from(CAP_INCLINE_STEP);
                if let Some(v) = stepper_value(text, Scale::TENTHS, step, low.into(), high.into()) {
                    self.change_cap_incline(v - i32::from(self.settings.cap_incline));
                }
            }
            Target::RampRate => {
                let (low, high) = RAMP_RATE_RANGE;
                let step = i32::from(RAMP_RATE_STEP);
                let scale = Scale::speed(units);
                if let Some(rate) = stepper_value(text, scale, step, low.into(), high.into())
                    .and_then(|v| u16::try_from(v).ok())
                {
                    self.set_ramp_rate(rate);
                }
            }
            Target::GentleStopSpeed => {
                let (low, high) = GENTLE_STOP_SPEED_RANGE;
                let step = i32::from(GENTLE_STOP_SPEED_STEP);
                let scale = Scale::speed(units);
                if let Some(v) = stepper_value(text, scale, step, low.into(), high.into()) {
                    self.change_gentle_stop_speed(v - i32::from(self.settings.gentle_stop_speed));
                }
            }
            Target::HrMax => {
                let (low, high) = zones::HR_MAX_RANGE;
                if let Some(v) = stepper_value(text, Scale::ONE, 1, low.into(), high.into()) {
                    self.change_hr_zones(|z| z.change_max(v - i32::from(z.max)));
                }
            }
            Target::HrZoneUpper(number) => {
                let bounds = self.settings.hr_zones.bounds();
                let Some(&(_, upper)) = usize::try_from(number)
                    .ok()
                    .filter(|n| (1..=4).contains(n))
                    .and_then(|n| bounds.get(n - 1))
                else {
                    return;
                };
                // The zone limits themselves are kept by `change_upper`, as for the buttons.
                let high = zones::HR_MAX_RANGE.1.into();
                if let Some(v) = stepper_value(text, Scale::ONE, 1, 0, high) {
                    self.change_hr_zones(|z| z.change_upper(number, v - i32::from(upper)));
                }
            }
            Target::Quick(axis) => {
                let list = self.quick_list(axis);
                let Some(&current) = list.get(self.quick_selected(axis)) else {
                    return;
                };
                let scale = match axis {
                    quick::QuickAxis::Speed => Scale::speed(units),
                    quick::QuickAxis::Incline => Scale::TENTHS,
                };
                let (low, high) = axis.range();
                // A value another button already has is refused: the buttons would step past
                // it, but a typed value is taken as typed or not at all.
                if let Some(v) = stepper_value(text, scale, axis.step(), low, high)
                    .filter(|v| *v == current || !list.contains(v))
                {
                    let steps = (v - current) / axis.step();
                    self.quick_intent(UiIntent::QuickEdit(axis, quick::Edit::Step(steps)));
                }
            }
        }
    }

    /// As [`Self::change_cap_speed`], over [`CAP_INCLINE_RANGE`].
    fn change_cap_incline(&mut self, delta: i32) {
        let (low, high) = CAP_INCLINE_RANGE;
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

/// An intent in the session log's words: its name and its value in raw units, if it has one.
/// Names only; nothing is built here.
pub(super) fn intent_note(intent: &Intent) -> (&'static str, Option<i32>) {
    match *intent {
        Intent::SetSpeed(speed) => ("set_speed", Some(i32::from(speed.centi_kmh()))),
        Intent::SetIncline(incline) => ("set_incline", Some(i32::from(incline.deci_percent()))),
        Intent::Start => ("start", None),
        Intent::Pause => ("pause", None),
        Intent::Stop => ("stop", None),
        Intent::StopNow => ("stop_now", None),
        Intent::ConfirmReconnect { resume } => ("confirm_reconnect", Some(i32::from(resume))),
        Intent::RequestControl => ("request_control", None),
        Intent::Reset => ("reset", None),
        Intent::SetCaps(_) => ("set_caps", None),
        Intent::SetRampRate(rate) => ("set_ramp_rate", Some(i32::from(rate.centi_kmh_per_s()))),
    }
}

/// A command in the session log's words, as [`intent_note`].
pub(super) fn command_note(command: &BeltCommand) -> (&'static str, Option<i32>) {
    match *command {
        BeltCommand::Speed(speed) => ("set_target_speed", Some(i32::from(speed.centi_kmh()))),
        BeltCommand::Incline(incline) => (
            "set_target_inclination",
            Some(i32::from(incline.deci_percent())),
        ),
        BeltCommand::Start => ("start_or_resume", None),
        BeltCommand::Stop => ("stop", None),
        BeltCommand::Pause => ("pause", None),
        BeltCommand::RequestControl => ("request_control", None),
        BeltCommand::Reset => ("reset", None),
    }
}

/// An editor row from the UI's integers.
fn row_ref(block: i32, step: i32) -> Option<StepRef> {
    editor::row_ref(block, step)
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
