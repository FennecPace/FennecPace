//! Running a [`Workout`].
//!
//! Sans-IO and deterministic: the engine has no clock, no threads and no I/O. The caller feeds it
//! [`Engine::tick`] with the time elapsed since the last tick and the machine's reported total
//! distance, and calls the commands (Start, Pause, Resume, Skip, Stop, extend, one more rep, today
//! offset, console override). Each call returns the [`Event`]s that happened; [`Engine::snapshot`]
//! is the state a run screen shows, and [`Engine::desired`] the speed and incline the current
//! moment asks for.
//!
//! The engine never talks to the treadmill and never assumes its target was applied: clamping to
//! caps and machine range, ramping and writing are [`crate::control`]'s job (safety rules 2 and 6).
//! What Pause and Stop send to the belt depends on the probe (rule 8) and is also decided there;
//! the engine only holds or ends its timers.
//!
//! # Counting
//!
//! - Time steps count down the ticked time. Time left over when a step ends carries into the next
//!   step, so a long tick advances through several steps and reports every transition.
//! - Distance steps end on the machine's reported total distance, never on app-side integration.
//!   The engine keeps an odometer of the forward deltas of the reported value: a value going
//!   backwards is taken as a new baseline (no progress, no regress), a jump forward counts in
//!   full. Distance past a step's end carries into the next step. Without distance reports a
//!   distance step runs until Skip. A tick that ends a distance step gives all its time to that
//!   step, because the moment the distance was reached inside the tick is unknown.
//! - Open steps run until Skip.
//! - Zero-length steps end as soon as they start, with their events.
//! - At most [`MAX_TRANSITIONS_PER_CALL`] steps end per call. Time not yet consumed then waits in a
//!   backlog for the next call, so nothing is lost and the work per call stays bounded.
//!
//! # Cues
//!
//! Before a step ends on its own, the engine emits [`Event::NextStep`] once when the time left
//! drops to [`EngineConfig::announce_before`], and a [`Event::Countdown`] for each of the last
//! [`EngineConfig::countdown_from`] seconds (3-2-1). For distance steps the time left is estimated
//! from the reported speed. Cues fire at most once each per step, at most one countdown per call
//! (the lowest second reached), and none for a step that ends within the same call. Extending a
//! step re-arms them.
//!
//! # No target
//!
//! A [`Target::NoTarget`] step asks for its walking speed, but never for more than the belt ran at
//! when the step began: the belt slows down for it and never speeds up. A measured speed a little
//! below the walking speed ([`WALKING_PACE_SLACK`]) counts as the walking speed. The first step
//! of a run, and one that begins while the belt stands, has no speed to go by and asks for the
//! walking speed. What the user sets during the step holds until the next one, as in every step.
//!
//! # Routes
//!
//! A step with a [`Route`](super::route::Route) takes its incline from the hills: the desired
//! incline changes within the step, by the distance covered in it, without a step change and
//! without its cues. A console override of the incline holds for the rest of the step, or until
//! "back to plan": the hills never take the deck back by themselves (safety rule 4).
//!
//! # Ramp lead
//!
//! With a [`RampLead`] configured ([`EngineConfig::ramp_lead`], [`Engine::set_ramp_lead`]; off by
//! default, the app sets it from its "Ramp lead" setting), the engine asks for the next
//! step's speed before the step begins when that speed is higher, so that the belt is at pace when
//! the step starts: going from 9.1 to 16.7 km/h takes a belt several seconds, a big share of a
//! 0:40 rep. Step times do not
//! change: only [`Engine::desired`] changes early.
//!
//! - The lead starts when the time left in the current step drops to [`RampLead::lead_time`]:
//!   the speed difference divided by the ramp rate, plus the controller's latency, at most
//!   [`MAX_RAMP_LEAD`]. A step shorter than that is led from its start, and the belt arrives late.
//!   The time left is exact for time steps and estimated from the reported speed for distance
//!   steps; an open step, or a distance step without a reported speed, is not led.
//! - Upwards only. A slower step is never led: the current step runs at its pace to its end.
//! - A step without a target is never led, and out of one the lead is sized from the reported
//!   speed: the runner may have changed it.
//! - Speed only, never incline.
//! - The led speed is an ordinary desired speed: it is clamped, snapped, ramped and gated
//!   downstream exactly like a step's own target, and nothing is desired before [`Engine::start`]
//!   (safety rules 2, 3, 5 and 6).
//! - The next step is announced ([`Event::NextStep`]) no later than the lead starts, so the belt
//!   never speeds up unannounced.
//! - A console override of the speed, [`Engine::pause`] during a lead and [`Engine::cancel_lead`]
//!   (for a link loss or a failed write) end the lead for this boundary: the next step then ramps
//!   from its start, as without the lead. [`Engine::extend_step`] takes a lead back and lets it
//!   start again at the new end. Skip starts the next step, whose target the lead already asked
//!   for.
//! - Once started, a lead holds until the boundary even if the rate changes: a faster rate brings
//!   the belt to pace early, a slower one late. It does not slow down and speed up again.
//!
//! The lead time assumes the belt follows the commanded ramp. The app has been tried on very few
//! treadmills; on another one the belt may arrive early or late.

use std::time::Duration;

use super::model::{Step, StepEnd, StepKind, Target, Workout};
use super::plan::{Cursor, Plan, RepeatPosition};
use super::target::{PaceTable, TargetSpeed, TodayOffset, resolve};
use crate::control::belt::WALKING_PACE_SLACK;
use crate::control::targets::{DEFAULT_SETTLE, RampRate};
use crate::session::Rise;
use crate::units::{Distance, Incline, Speed};

/// Upper bound on step transitions handled in one call.
pub const MAX_TRANSITIONS_PER_CALL: u32 = 1000;

/// How much [`Engine::extend_step`] adds.
pub const EXTEND_BY: Duration = Duration::from_secs(30);

/// Longest time before a step boundary at which a ramp lead may start.
// A choice, not a measurement. It bounds how long the belt runs faster than the current step
// asks for: at the slowest ramp rate it covers a rise of 6 km/h.
pub const MAX_RAMP_LEAD: Duration = Duration::from_secs(30);

/// Settings of the ramp lead. See the [module documentation](self#ramp-lead).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RampLead {
    /// The ramp rate the belt controller uses.
    pub rate: RampRate,
    /// Time between a new desired speed and the controller's first write for it: its settle
    /// time ([`crate::control::targets::TargetConfig::settle`]).
    pub latency: Duration,
    /// The highest speed the controller will write (machine maximum and user cap), if known.
    /// Used only to size the lead: a target above it is ramped to no further than this, so the
    /// lead is shorter. It never makes a lead longer and limits nothing by itself.
    pub speed_limit: Option<Speed>,
}

impl RampLead {
    /// A lead for `rate` with the controller's default settle time and no known speed limit.
    #[must_use]
    pub const fn new(rate: RampRate) -> Self {
        Self {
            rate,
            latency: DEFAULT_SETTLE,
            speed_limit: None,
        }
    }

    /// How long before a step boundary the ramp from `from` to `to` has to start so that it
    /// ends at the boundary: the difference divided by the rate (rounded up to a millisecond)
    /// plus the latency, at most [`MAX_RAMP_LEAD`]. `None` when `to` is not higher than `from`,
    /// also after both are cut to the speed limit: there is nothing to lead.
    #[must_use]
    pub fn lead_time(&self, from: Speed, to: Speed) -> Option<Duration> {
        let limit = self.speed_limit.map_or(u16::MAX, Speed::centi_kmh);
        let from = from.centi_kmh().min(limit);
        let to = to.centi_kmh().min(limit);
        let delta = to.checked_sub(from).filter(|delta| *delta > 0)?;
        let rate = u64::from(self.rate.centi_kmh_per_s());
        let millis = (u64::from(delta) * 1000).div_ceil(rate);
        Some(
            self.latency
                .saturating_add(Duration::from_millis(millis))
                .min(MAX_RAMP_LEAD),
        )
    }
}

/// Settings fixed for one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineConfig {
    /// The machine's speed step (from the supported speed range). Zero means 0.01 km/h.
    pub speed_increment: Speed,
    /// When to announce the next step, as time left in the current one.
    pub announce_before: Duration,
    /// First second of the countdown; `3` gives 3-2-1, `0` disables it.
    pub countdown_from: u8,
    /// The ramp lead, or `None` for no lead. Unlike the rest it can be replaced during the run
    /// with [`Engine::set_ramp_lead`].
    pub ramp_lead: Option<RampLead>,
}

impl Default for EngineConfig {
    /// 0.1 km/h grid, announce 10 s ahead, 3-2-1 countdown, no ramp lead.
    fn default() -> Self {
        Self {
            speed_increment: Speed::from_centi_kmh(10),
            announce_before: Duration::from_secs(10),
            countdown_from: 3,
            ramp_lead: None,
        }
    }
}

/// What the caller reports on each tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TickInput {
    /// Time since the previous tick.
    pub elapsed: Duration,
    /// The machine's reported total distance, if it reports one.
    pub total_distance: Option<Distance>,
    /// The measured belt speed, used only to estimate the time left in distance steps.
    pub speed: Option<Speed>,
}

/// Run state of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Built, not started: waiting for the user to confirm (safety rule 5).
    Ready,
    /// Counting.
    Running,
    /// Timers held.
    Paused,
    /// Over.
    Finished(FinishReason),
}

/// Why a run is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FinishReason {
    /// The last step ended or was skipped.
    Completed,
    /// The user pressed Stop.
    Stopped,
}

/// Why a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepEndReason {
    /// Its time or distance was reached.
    Completed,
    /// The user pressed Skip.
    Skipped,
    /// The user pressed Stop.
    Stopped,
}

/// A step as the UI and the cues show it, with its target resolved for the current offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepInfo {
    /// Zero-based position in the expanded step list.
    pub index: u64,
    /// Role of the step.
    pub kind: StepKind,
    /// When it ends, as planned (without extensions).
    pub end: StepEnd,
    /// The target as written in the workout.
    pub target: Target,
    /// The target resolved to a belt speed.
    pub speed: TargetSpeed,
    /// Incline of the step; `None` keeps the current one. On a route, the incline where the
    /// runner is, or at its start for a step that has not begun.
    pub incline: Option<Incline>,
    /// Round of the repeat group, if any.
    pub repeat: Option<RepeatPosition>,
}

/// Result of a finished step. The lap the recording closes for it is its own
/// ([`crate::session::Recorder::lap`]): that one holds the distance up to the tick that ended
/// the step, this one stops at the step's length and carries the rest into the next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepResult {
    /// Zero-based position in the expanded step list.
    pub index: u64,
    /// Why it ended.
    pub reason: StepEndReason,
    /// Time spent in the step, pauses excluded.
    pub elapsed: Duration,
    /// Machine-reported distance covered in the step.
    pub distance: Distance,
}

/// Something the rest of the app must react to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A step began; its target is now the desired one.
    StepStarted(StepInfo),
    /// A step ended.
    StepEnded(StepResult),
    /// Announcement of what comes next ("next: 1 minute at 4:30"). `None`: the workout ends.
    NextStep(Option<StepInfo>),
    /// Countdown beep: this many seconds (or fewer) are left in the step.
    Countdown(u8),
    /// The timers stopped.
    Paused,
    /// The timers run again.
    Resumed,
    /// The run is over. Always the last event.
    Finished(FinishReason),
}

/// Time or distance left in the current step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Remaining {
    /// Time left.
    Time(Duration),
    /// Distance left.
    Distance(Distance),
    /// Runs until Skip.
    Open,
}

/// What the belt should do right now, before clamping and ramping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Desired {
    /// Belt speed; `None` leaves the speed alone (keep, overridden, unresolved, not running).
    pub speed: Option<Speed>,
    /// Incline; `None` leaves the incline alone.
    pub incline: Option<Incline>,
}

/// A change the user made on the treadmill's own console (safety rule 4: the machine wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConsoleChange {
    /// The speed was changed on the console.
    Speed,
    /// The incline was changed on the console.
    Incline,
}

/// Everything a run screen needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    /// Run state.
    pub phase: Phase,
    /// The current step; `None` once finished.
    pub current: Option<StepInfo>,
    /// The step after it; `None` on the last step.
    pub next: Option<StepInfo>,
    /// Time spent in the current step.
    pub step_elapsed: Duration,
    /// Time or distance left in the current step (extensions included).
    pub step_remaining: Remaining,
    /// Progress through the current step in per mille; `None` for open steps.
    pub step_progress: Option<u16>,
    /// The speed target was overridden on the console; holds until the next step.
    pub speed_overridden: bool,
    /// The incline target was overridden on the console; holds until the next step.
    pub incline_overridden: bool,
    /// Machine-reported distance covered in the current step.
    pub step_distance: Distance,
    /// The next step's speed, while the engine asks for it ahead of the step (ramp lead).
    pub lead_speed: Option<Speed>,
    /// Steps that have ended.
    pub steps_done: u64,
    /// Steps in the expanded list, reps added during the run included.
    pub total_steps: u64,
    /// Running time, pauses excluded.
    pub active_time: Duration,
    /// Time spent paused.
    pub paused_time: Duration,
    /// Planned time of the time-based steps still ahead, including what is left of the current
    /// one. Distance and open steps are not included.
    pub planned_time_left: Duration,
    /// Machine-reported distance since start, pauses excluded.
    pub distance: Distance,
    /// The current today offset.
    pub today_offset: TodayOffset,
}

/// Why a workout cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartError {
    /// The workout expands to no steps at all.
    NoSteps,
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSteps => f.write_str("workout has no steps"),
        }
    }
}

impl std::error::Error for StartError {}

/// Why a command was refused. A refused command changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandError {
    /// The command does not apply in this phase (e.g. Pause before Start, Skip after the end).
    WrongPhase(Phase),
    /// Extend applies to time steps only.
    NotTimeStep,
    /// One more rep applies inside a repeat group only.
    NotInRepeat,
    /// A counter would overflow.
    Overflow,
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongPhase(phase) => write!(f, "not possible while {phase:?}"),
            Self::NotTimeStep => f.write_str("only a time step can be extended"),
            Self::NotInRepeat => f.write_str("the current step is not in a repeat group"),
            Self::Overflow => f.write_str("limit reached"),
        }
    }
}

impl std::error::Error for CommandError {}

/// Where the ramp lead of the current step's end stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeadState {
    /// Not started; starts when it is due.
    Idle,
    /// The next step's speed is desired.
    Active,
    /// Ended for this boundary; does not start again before the next step.
    Cancelled,
}

/// Per-step counters, reset when a step starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StepProgress {
    elapsed: Duration,
    extension: Duration,
    /// Odometer value where the step began.
    start: u32,
    speed_overridden: bool,
    incline_overridden: bool,
    /// The most a step without a target may ask for: the belt speed when the step began.
    /// `None`: not known, or the belt stood.
    entry_speed: Option<Speed>,
    /// Highest countdown second still to fire; 0 when done.
    countdown_next: u8,
    announced: bool,
    lead: LeadState,
}

impl StepProgress {
    const fn new(start: u32, countdown_from: u8) -> Self {
        Self {
            elapsed: Duration::ZERO,
            extension: Duration::ZERO,
            start,
            speed_overridden: false,
            incline_overridden: false,
            entry_speed: None,
            countdown_next: countdown_from,
            announced: false,
            lead: LeadState::Idle,
        }
    }
}

/// The workout engine. See the module docs.
#[derive(Debug, Clone)]
pub struct Engine {
    plan: Plan,
    paces: PaceTable,
    config: EngineConfig,
    offset: TodayOffset,
    phase: Phase,
    current: Option<Cursor>,
    progress: StepProgress,
    /// The reported distance covered while running, in metres.
    odometer: Rise,
    last_speed: Option<Speed>,
    active_time: Duration,
    paused_time: Duration,
    backlog: Duration,
    steps_done: u64,
}

impl Engine {
    /// Prepares a run of `workout`. The workout is copied; the run starts with [`Self::start`].
    ///
    /// # Errors
    ///
    /// [`StartError::NoSteps`] when the workout expands to no steps.
    pub fn new(
        workout: &Workout,
        paces: PaceTable,
        config: EngineConfig,
        offset: TodayOffset,
    ) -> Result<Self, StartError> {
        let plan = Plan::new(workout);
        let current = plan.first().ok_or(StartError::NoSteps)?;
        Ok(Self {
            plan,
            paces,
            config,
            offset,
            phase: Phase::Ready,
            current: Some(current),
            progress: StepProgress::new(0, config.countdown_from),
            odometer: Rise::default(),
            last_speed: None,
            active_time: Duration::ZERO,
            paused_time: Duration::ZERO,
            backlog: Duration::ZERO,
            steps_done: 0,
        })
    }

    /// The expanded step list, for showing the plan.
    #[must_use]
    pub const fn plan(&self) -> &Plan {
        &self.plan
    }

    /// Run state.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// The current step as written in the workout, note included.
    #[must_use]
    pub fn current_step(&self) -> Option<&Step> {
        self.plan.step(self.current?)
    }

    /// Starts the run after the user confirmed. Emits the first [`Event::StepStarted`].
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] unless the engine is [`Phase::Ready`].
    pub fn start(&mut self) -> Result<Vec<Event>, CommandError> {
        self.expect_phase(Phase::Ready)?;
        self.phase = Phase::Running;
        let mut events = Vec::new();
        if let Some(info) = self.current.and_then(|c| self.info(c)) {
            events.push(Event::StepStarted(info));
        }
        self.settle(&mut events);
        Ok(events)
    }

    /// Holds the step timer.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] unless running.
    pub fn pause(&mut self) -> Result<Vec<Event>, CommandError> {
        self.expect_phase(Phase::Running)?;
        self.phase = Phase::Paused;
        // A pause ends a lead under way: the belt is not sped up for this boundary again.
        if self.progress.lead == LeadState::Active {
            self.progress.lead = LeadState::Cancelled;
        }
        Ok(vec![Event::Paused])
    }

    /// Lets the step timer run again.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] unless paused.
    pub fn resume(&mut self) -> Result<Vec<Event>, CommandError> {
        self.expect_phase(Phase::Paused)?;
        self.phase = Phase::Running;
        let mut events = vec![Event::Resumed];
        self.settle(&mut events);
        Ok(events)
    }

    /// Ends the current step and goes to the next one (there is no Back). Skipping the last step
    /// finishes the run. A paused run stays paused.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] unless running or paused.
    pub fn skip(&mut self) -> Result<Vec<Event>, CommandError> {
        self.expect_active()?;
        let mut events = Vec::new();
        self.end_step(StepEndReason::Skipped, self.odometer.sum(), &mut events);
        self.settle(&mut events);
        Ok(events)
    }

    /// Ends the run.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] when already finished.
    pub fn stop(&mut self) -> Result<Vec<Event>, CommandError> {
        if let Phase::Finished(_) = self.phase {
            return Err(CommandError::WrongPhase(self.phase));
        }
        let mut events = Vec::new();
        if self.phase != Phase::Ready
            && let Some(cursor) = self.current
        {
            events.push(Event::StepEnded(self.result(
                cursor,
                StepEndReason::Stopped,
                self.odometer.sum(),
            )));
            self.steps_done = self.steps_done.saturating_add(1);
        }
        self.current = None;
        self.phase = Phase::Finished(FinishReason::Stopped);
        events.push(Event::Finished(FinishReason::Stopped));
        Ok(events)
    }

    /// Adds [`EXTEND_BY`] to the current time step and re-arms its cues.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] unless running or paused; [`CommandError::NotTimeStep`] for
    /// distance and open steps; [`CommandError::Overflow`] at the [`Duration`] limit.
    pub fn extend_step(&mut self) -> Result<(), CommandError> {
        self.expect_active()?;
        match self.current_step().map(|s| s.end) {
            Some(StepEnd::Time(_)) => {}
            _ => return Err(CommandError::NotTimeStep),
        }
        self.progress.extension = self
            .progress
            .extension
            .checked_add(EXTEND_BY)
            .ok_or(CommandError::Overflow)?;
        self.progress.countdown_next = self.config.countdown_from;
        self.progress.announced = false;
        // The boundary moved away: a lead under way is taken back and starts again when due.
        if self.progress.lead == LeadState::Active {
            self.progress.lead = LeadState::Idle;
        }
        Ok(())
    }

    /// Adds one round to the repeat group the current step belongs to.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] unless running or paused; [`CommandError::NotInRepeat`]
    /// outside a repeat group; [`CommandError::Overflow`] when its round count is at the limit.
    pub fn add_rep(&mut self) -> Result<(), CommandError> {
        self.expect_active()?;
        let cursor = self.current.ok_or(CommandError::NotInRepeat)?;
        if self.plan.repeat_position(cursor).is_none() {
            return Err(CommandError::NotInRepeat);
        }
        let next = self.plan.next(cursor);
        if self.plan.add_round(cursor) {
            if self.plan.next(cursor) != next {
                // Another step comes now than the one announced.
                self.progress.announced = false;
            }
            Ok(())
        } else {
            Err(CommandError::Overflow)
        }
    }

    /// Shifts every pace target by `offset` from now on, including the current step (still
    /// clamped to caps downstream). Allowed in every phase.
    pub const fn set_today_offset(&mut self, offset: TodayOffset) {
        self.offset = offset;
    }

    /// Records that the user changed speed or incline on the console. The step keeps its timer;
    /// its target for that value is marked overridden and no longer desired until the next step.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] unless running or paused.
    pub fn console_override(&mut self, change: ConsoleChange) -> Result<(), CommandError> {
        self.expect_active()?;
        match change {
            ConsoleChange::Speed => {
                self.progress.speed_overridden = true;
                // The machine wins (safety rule 4): no lead for this boundary either.
                self.progress.lead = LeadState::Cancelled;
            }
            ConsoleChange::Incline => self.progress.incline_overridden = true,
        }
        Ok(())
    }

    /// The user chose "back to plan" after a console override: the step's targets apply again.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] unless running or paused.
    pub fn back_to_plan(&mut self) -> Result<(), CommandError> {
        self.expect_active()?;
        self.progress.speed_overridden = false;
        self.progress.incline_overridden = false;
        Ok(())
    }

    /// As [`Self::back_to_plan`], for the incline alone.
    ///
    /// # Errors
    ///
    /// [`CommandError::WrongPhase`] before the start and after the end.
    pub fn incline_to_plan(&mut self) -> Result<(), CommandError> {
        self.expect_active()?;
        self.progress.incline_overridden = false;
        Ok(())
    }

    /// Replaces the ramp lead settings: `None` switches the lead off, also one under way. For a
    /// changed ramp rate, speed limit or feature flag. Allowed in every phase.
    ///
    /// A lead under way stays under way when only its settings change (see the
    /// [module documentation](self#ramp-lead)).
    pub const fn set_ramp_lead(&mut self, lead: Option<RampLead>) {
        self.config.ramp_lead = lead;
        if lead.is_none() && matches!(self.progress.lead, LeadState::Active) {
            self.progress.lead = LeadState::Idle;
        }
    }

    /// Ends the ramp lead for the current step's end, whether it has started or not: the next
    /// step ramps from its start. For what the engine cannot see: a link loss, a failed or
    /// refused speed write. Does nothing before start and after the end.
    pub const fn cancel_lead(&mut self) {
        if matches!(self.phase, Phase::Running | Phase::Paused) {
            self.progress.lead = LeadState::Cancelled;
        }
    }

    /// Advances the run by `input.elapsed`. While paused the time counts as paused time and the
    /// reported distance is taken as a new baseline. Before start and after the end only the
    /// baseline is updated.
    pub fn tick(&mut self, input: TickInput) -> Vec<Event> {
        let mut events = Vec::new();
        if input.speed.is_some() {
            self.last_speed = input.speed;
        }
        let reported = input.total_distance.map(Distance::metres);
        match self.phase {
            Phase::Running => {
                self.odometer.report(reported);
                self.active_time = self.active_time.saturating_add(input.elapsed);
                let pending = self.backlog.saturating_add(input.elapsed);
                self.advance(pending, &mut events);
            }
            Phase::Paused => {
                self.paused_time = self.paused_time.saturating_add(input.elapsed);
                self.odometer.rebase(reported);
            }
            Phase::Ready | Phase::Finished(_) => self.odometer.rebase(reported),
        }
        events
    }

    /// What the belt should do now. Nothing before start and after the end. While paused the
    /// step's targets are still reported: what Pause means for the belt is decided downstream.
    /// During a ramp lead the speed is the next step's.
    #[must_use]
    pub fn desired(&self) -> Desired {
        let planned = self.planned();
        Desired {
            speed: if self.progress.speed_overridden {
                None
            } else {
                self.lead_speed().or(planned.speed)
            },
            incline: if self.progress.incline_overridden {
                None
            } else {
                planned.incline
            },
        }
    }

    /// What the current step plans for the belt, whether or not a console change overrides it
    /// right now: what "back to plan" brings back. Nothing before start and after the end. A
    /// ramp lead is left out: the plan of this step, not of the next.
    #[must_use]
    pub fn planned(&self) -> Desired {
        let (Phase::Running | Phase::Paused) = self.phase else {
            return Desired::default();
        };
        let Some(step) = self.current_step() else {
            return Desired::default();
        };
        Desired {
            speed: self.step_speed(step.target),
            incline: step.incline_at(self.covered()),
        }
    }

    /// The state a run screen shows.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let current = self.current.and_then(|c| self.info(c));
        let next = self.next_info();
        let step_remaining = self.remaining();
        let after = self
            .current
            .map_or(Duration::ZERO, |c| self.plan.planned_time_after(c));
        let planned_time_left = match step_remaining {
            Remaining::Time(left) => after.saturating_add(left),
            Remaining::Distance(_) | Remaining::Open => after,
        };
        Snapshot {
            phase: self.phase,
            current,
            next,
            step_elapsed: self.progress.elapsed,
            step_remaining,
            step_progress: self.step_progress(),
            speed_overridden: self.progress.speed_overridden,
            incline_overridden: self.progress.incline_overridden,
            step_distance: Distance::from_metres(self.covered()),
            lead_speed: self.lead_speed(),
            steps_done: self.steps_done,
            total_steps: self.plan.total_steps(),
            active_time: self.active_time,
            paused_time: self.paused_time,
            planned_time_left,
            distance: Distance::from_metres(self.odometer.sum()),
            today_offset: self.offset,
        }
    }

    fn expect_phase(&self, phase: Phase) -> Result<(), CommandError> {
        if self.phase == phase {
            Ok(())
        } else {
            Err(CommandError::WrongPhase(self.phase))
        }
    }

    fn expect_active(&self) -> Result<(), CommandError> {
        match self.phase {
            Phase::Running | Phase::Paused => Ok(()),
            Phase::Ready | Phase::Finished(_) => Err(CommandError::WrongPhase(self.phase)),
        }
    }

    /// The speed the current step asks for with its `target`: a step without a target never
    /// speeds the belt up.
    fn step_speed(&self, target: Target) -> Option<Speed> {
        let speed = self.resolve(target).speed()?;
        match (target, self.progress.entry_speed) {
            (Target::NoTarget { .. }, Some(entry))
                if entry.centi_kmh().saturating_add(WALKING_PACE_SLACK) < speed.centi_kmh() =>
            {
                Some(entry)
            }
            _ => Some(speed),
        }
    }

    /// The speed the current step holds the belt at, for the ramp lead: `None` for a step that
    /// keeps the speed or leaves it to the runner.
    fn held_speed(&self) -> Option<Speed> {
        match self.current_step()?.target {
            Target::NoTarget { .. } => None,
            target => self.resolve(target).speed(),
        }
    }

    fn resolve(&self, target: Target) -> TargetSpeed {
        resolve(
            target,
            &self.paces,
            self.offset,
            self.config.speed_increment,
        )
    }

    fn info(&self, cursor: Cursor) -> Option<StepInfo> {
        let step = self.plan.step(cursor)?;
        Some(StepInfo {
            index: cursor.index(),
            kind: step.kind,
            end: step.end,
            target: step.target,
            speed: self.resolve(step.target),
            incline: step.incline_at(if self.current == Some(cursor) {
                self.covered()
            } else {
                0
            }),
            repeat: self.plan.repeat_position(cursor),
        })
    }

    /// The step after the current one; `None` on the last.
    fn next_info(&self) -> Option<StepInfo> {
        self.info(self.plan.next(self.current?)?)
    }

    /// Announces the next step, once per step.
    fn announce_next(&mut self, events: &mut Vec<Event>) {
        if !std::mem::replace(&mut self.progress.announced, true) {
            events.push(Event::NextStep(self.next_info()));
        }
    }

    fn covered(&self) -> u32 {
        self.odometer.sum().saturating_sub(self.progress.start)
    }

    fn remaining(&self) -> Remaining {
        match self.current_step().map(|s| s.end) {
            Some(StepEnd::Time(time)) => Remaining::Time(
                time.saturating_add(self.progress.extension)
                    .saturating_sub(self.progress.elapsed),
            ),
            Some(StepEnd::Distance(d)) => Remaining::Distance(Distance::from_metres(
                d.metres().saturating_sub(self.covered()),
            )),
            Some(StepEnd::Open) => Remaining::Open,
            None => Remaining::Time(Duration::ZERO),
        }
    }

    fn step_progress(&self) -> Option<u16> {
        let (done, total) = match self.current_step()?.end {
            StepEnd::Time(time) => (
                self.progress.elapsed.as_millis(),
                time.saturating_add(self.progress.extension).as_millis(),
            ),
            StepEnd::Distance(d) => (u128::from(self.covered()), u128::from(d.metres())),
            StepEnd::Open => return None,
        };
        if total == 0 {
            return Some(1000);
        }
        let permille = done.saturating_mul(1000) / total;
        Some(u16::try_from(permille.min(1000)).unwrap_or(1000))
    }

    /// Time left in the current step: exact for time steps, estimated from the reported speed for
    /// distance steps, `None` when unknown.
    fn time_left(&self) -> Option<Duration> {
        match self.remaining() {
            Remaining::Time(left) => Some(left),
            Remaining::Distance(left) => {
                let centi = u64::from(self.last_speed?.centi_kmh());
                if centi == 0 {
                    return None;
                }
                // metres / (centi / 100 km/h) = metres * 360_000 / centi milliseconds.
                let millis = u64::from(left.metres()) * 360_000 / centi;
                Some(Duration::from_millis(millis))
            }
            Remaining::Open => None,
        }
    }

    /// The next step's speed if a ramp lead could apply to the end of the current step: a lead
    /// is configured, the next step has a length and resolves to a speed, and that speed is
    /// higher than the current step's (if the current step has one).
    fn lead_target(&self) -> Option<Speed> {
        self.config.ramp_lead?;
        let next = self.plan.step(self.plan.next(self.current?)?)?;
        // A step without length never runs at its speed.
        if next.end.is_zero() {
            return None;
        }
        // Nor is the belt sped up for a step without a target.
        if matches!(next.target, Target::NoTarget { .. }) {
            return None;
        }
        let target = self.resolve(next.target).speed()?;
        match self.held_speed() {
            // Never lead downwards, and never towards the same speed.
            Some(planned) if target <= planned => None,
            _ => Some(target),
        }
    }

    /// The speed desired ahead of the next step, while a ramp lead is under way.
    fn lead_speed(&self) -> Option<Speed> {
        if self.phase != Phase::Running
            || self.progress.lead != LeadState::Active
            || self.progress.speed_overridden
        {
            return None;
        }
        self.lead_target()
    }

    /// Whether the ramp lead has to start now: the time left in the step has dropped to the
    /// time the ramp needs. The ramp is taken to start at the current step's speed, or at the
    /// reported belt speed if the step has none (keep, no target). Not due when either cannot be told.
    fn lead_due(&self) -> bool {
        let Some(lead) = self.config.ramp_lead else {
            return false;
        };
        if self.progress.speed_overridden {
            return false;
        }
        let Some(target) = self.lead_target() else {
            return false;
        };
        let Some(from) = self.held_speed().or(self.last_speed) else {
            return false;
        };
        match (lead.lead_time(from, target), self.time_left()) {
            (Some(needed), Some(left)) => left <= needed,
            _ => false,
        }
    }

    /// Starts the ramp lead when it is due, announcing the next step first if that has not
    /// happened yet.
    fn start_lead_if_due(&mut self, events: &mut Vec<Event>) {
        if self.progress.lead != LeadState::Idle || !self.lead_due() {
            return;
        }
        self.progress.lead = LeadState::Active;
        self.announce_next(events);
    }

    /// Passes zero-length steps after a command, using up any backlog when running.
    fn settle(&mut self, events: &mut Vec<Event>) {
        let pending = if self.phase == Phase::Running {
            std::mem::take(&mut self.backlog)
        } else {
            Duration::ZERO
        };
        self.advance(pending, events);
    }

    /// Consumes `pending` time through as many steps as it covers (bounded), then emits the cues
    /// of the step that is current at the end.
    fn advance(&mut self, mut pending: Duration, events: &mut Vec<Event>) {
        let mut transitions = 0;
        while let Some(end) = self.current_step().map(|s| s.end) {
            let boundary = match end {
                StepEnd::Time(time) => {
                    let total = time.saturating_add(self.progress.extension);
                    let left = total.saturating_sub(self.progress.elapsed);
                    if self.phase != Phase::Running && !left.is_zero() {
                        break;
                    }
                    if pending < left {
                        self.progress.elapsed = self.progress.elapsed.saturating_add(pending);
                        pending = Duration::ZERO;
                        break;
                    }
                    pending = pending.saturating_sub(left);
                    self.progress.elapsed = total;
                    self.odometer.sum()
                }
                StepEnd::Distance(d) => {
                    self.progress.elapsed = self.progress.elapsed.saturating_add(pending);
                    pending = Duration::ZERO;
                    if self.covered() < d.metres() {
                        break;
                    }
                    // Carry the distance past the end into the next step.
                    self.progress.start.saturating_add(d.metres())
                }
                StepEnd::Open => {
                    self.progress.elapsed = self.progress.elapsed.saturating_add(pending);
                    pending = Duration::ZERO;
                    break;
                }
            };
            self.end_step(StepEndReason::Completed, boundary, events);
            transitions += 1;
            if transitions >= MAX_TRANSITIONS_PER_CALL {
                break;
            }
        }
        match self.phase {
            Phase::Running => self.backlog = pending,
            Phase::Finished(_) => self.backlog = Duration::ZERO,
            // Paused calls bring no time; a backlog from before the pause waits for Resume.
            Phase::Ready | Phase::Paused => {}
        }
        if self.phase == Phase::Running && self.backlog.is_zero() {
            self.start_lead_if_due(events);
            self.emit_cues(events);
        }
    }

    /// Ends the current step at odometer value `boundary` and starts the next one, or finishes.
    fn end_step(&mut self, reason: StepEndReason, boundary: u32, events: &mut Vec<Event>) {
        let Some(cursor) = self.current else {
            return;
        };
        events.push(Event::StepEnded(self.result(cursor, reason, boundary)));
        self.steps_done = self.steps_done.saturating_add(1);
        self.progress = StepProgress::new(boundary, self.config.countdown_from);
        self.progress.entry_speed = self.last_speed.filter(|speed| *speed > Speed::ZERO);
        self.current = self.plan.next(cursor);
        match self.current.and_then(|c| self.info(c)) {
            Some(info) => events.push(Event::StepStarted(info)),
            None => {
                self.current = None;
                self.phase = Phase::Finished(FinishReason::Completed);
                events.push(Event::Finished(FinishReason::Completed));
            }
        }
    }

    fn result(&self, cursor: Cursor, reason: StepEndReason, boundary: u32) -> StepResult {
        StepResult {
            index: cursor.index(),
            reason,
            elapsed: self.progress.elapsed,
            distance: Distance::from_metres(boundary.saturating_sub(self.progress.start)),
        }
    }

    fn emit_cues(&mut self, events: &mut Vec<Event>) {
        let Some(left) = self.time_left() else {
            return;
        };
        if left.is_zero() {
            return;
        }
        if left <= self.config.announce_before {
            self.announce_next(events);
        }
        // Smallest whole second that is still >= the time left.
        let ceil_secs = left
            .as_secs()
            .saturating_add(u64::from(left.subsec_nanos() > 0));
        if let Ok(second) = u8::try_from(ceil_secs)
            && second <= self.progress.countdown_next
        {
            events.push(Event::Countdown(second));
            self.progress.countdown_next = second.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests;
