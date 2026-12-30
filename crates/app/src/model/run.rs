//! The run: what it consists of, how it starts, its timers and workout targets, and how it ends
//! (see "How a run is timed" and "Every way a run ends" in the model's documentation).

use std::time::Duration;

use fennecpace_core::control::belt::{Intent, StopState};
use fennecpace_core::control::targets::RampRate;
use fennecpace_core::cues::CueTracker;
use fennecpace_core::safety::caps::Adjustment;
use fennecpace_core::safety::link::GateState;
use fennecpace_core::session::{LapTrigger, Recorder, Rise, RunId, UnixMillis};
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::engine::{
    CommandError, ConsoleChange, Engine, EngineConfig, Event as EngineEvent, FinishReason,
    Phase as EnginePhase, RampLead,
};
use fennecpace_core::workout::model::{Target, Workout};
use fennecpace_core::workout::target::{PaceTable, TodayOffset};
use fennecpace_scan::runlog::IntentSource;

use super::chart::Chart;
use super::closing::Closing;
use super::deck::real_climb;
use super::history::{RunFacts, StoredRun};
use super::local_time::UtcOffset;
use super::toasts::Axis;
use super::types::{Command, DeviceId};
use super::view::{LapFlash, Page};
use super::{App, DATA_STALE_AFTER, EXACT_SPEED, KEEP_RUN_EVERY, history, voice};

/// What a running workout adds to a run.
#[derive(Debug)]
pub(super) struct WorkoutRun {
    pub(super) workout: Workout,
    pub(super) engine: Engine,
    /// The user confirmed the start sheet (safety rule: confirm before a plan first changes the
    /// belt). Before that no target is fed.
    pub(super) confirmed: bool,
    /// The step targets last handed to the belt controller, so each is requested once.
    pub(super) sent_speed: Option<Speed>,
    /// Whether the current step has no target.
    pub(super) no_target: bool,
    pub(super) sent_incline: Option<Incline>,
    /// Why hills of a route were held at a limit, as far as the user was told: a route goes
    /// past the same limit many times.
    pub(super) hill_limits: Vec<Adjustment>,
}

impl WorkoutRun {
    /// The step stops pursuing its target for `axis` (the console changed it, or the user kept
    /// the belt as it is after a reconnect).
    pub(super) fn console_override(&mut self, axis: Axis) {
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
pub(super) struct ConsoleNotice {
    /// The axis changed last, and what is said of it.
    pub(super) axis: Axis,
    pub(super) change: AxisChange,
    /// The other axis, if it was changed while this message was shown.
    pub(super) other: Option<AxisChange>,
    /// Shown for this long since the last change. It goes by itself after
    /// [`toasts::BASE_LIFETIME`], which keeps the console's values, as "Keep" does.
    pub(super) age: Duration,
}

impl ConsoleNotice {
    /// The message after a change of `axis`, joined with `shown`, the one on screen.
    pub(super) fn after(shown: Option<Self>, axis: Axis, change: AxisChange) -> Self {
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
pub(super) struct AxisChange {
    pub(super) console_value: i32,
    /// What the step plans for this axis; `None`: it plans nothing ("back to plan" is not
    /// offered for it).
    pub(super) plan_value: Option<i32>,
}

/// A run in progress.
#[derive(Debug)]
pub(super) struct RunState {
    pub(super) workout: Option<WorkoutRun>,
    pub(super) recorder: Recorder,
    /// Paused by the user (from the controller's plan timer effects).
    pub(super) held_by_user: bool,
    /// Stop was asked for; the run ends once the belt has stopped.
    pub(super) stopping: bool,
    /// The machine confirmed a stop since `stopping` was set.
    pub(super) stop_confirmed: bool,
    /// The app can neither stop nor slow this machine, as far as the last usable link showed.
    /// Remembered for the time the link is down: nothing will come of a Stop held for it.
    pub(super) beyond_control: bool,
    pub(super) flash: LapFlash,
    pub(super) console: Option<ConsoleNotice>,
    /// Speed and incline as the toast about console changes in a free run names them.
    pub(super) console_labels: (Option<String>, Option<String>),
    /// Time without a usable link during the run.
    pub(super) link_lost: Duration,
    /// The link dropped while the belt ran under this run, and nothing says yet that the belt
    /// does anything else: the person is taken to run on, so the timers do too. Ends when the
    /// link is back and the run carries on, or the user has to be asked.
    pub(super) riding: bool,
    /// Start was asked for on the screen that waits for the belt, this long ago.
    pub(super) start_asked: Option<Duration>,
    /// Wall clock when the run was opened.
    pub(super) started_at: UnixMillis,
    /// Offset of local time from UTC when the run was opened.
    pub(super) utc_offset: Option<UtcOffset>,
    /// The run is on the simulated treadmill.
    pub(super) simulated: bool,
    /// The timers ran in the previous settle, to notice when they start again.
    pub(super) timers_running: bool,
    /// Measured values over the active time, and lap and step markers.
    pub(super) chart: Chart,
    /// Countdown, step and speed cues for the screen and the sound.
    pub(super) cues: CueTracker,
    /// Fed time not yet handed to the cue tracker.
    pub(super) cue_elapsed: Duration,
    /// The spoken cues of the run.
    pub(super) voice: voice::Voice,
    /// When the recorder stood still, for the exported file.
    pub(super) pauses: Vec<history::Pause>,
    /// Energy and climb of this run, from the machine's totals.
    pub(super) kcal: Rise,
    pub(super) climb: Rise,
    /// The real incline of the treadmill at 0 %, 0.1 % (`super::deck`). It cannot change within
    /// a run.
    pub(super) incline_offset: i16,
    /// The run's identifier in the store.
    pub(super) id: RunId,
    /// Running time when the store last got a copy of the open run; zero: none yet.
    pub(super) kept_at: Duration,
}

impl RunState {
    /// The climb of this run, 0.1 m; `None` where the machine does not count it.
    pub(super) fn climbed(&self) -> Option<u32> {
        let metres = self.recorder.summary().distance.metres();
        self.climb
            .total()
            .map(|climb| real_climb(climb, metres, self.incline_offset))
    }
}

/// A run that ended and was saved: its summary is on screen until the user finishes or
/// discards it. No run is open meanwhile and nothing is sent to the belt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FinishedRun {
    /// The saved run, in the history.
    pub(super) id: RunId,
    /// The run was a workout.
    pub(super) workout: bool,
    /// The run ended without word from the machine that the belt stands: the summary warns
    /// until the machine says so.
    pub(super) belt_may_move: bool,
}

impl App {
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
            kcal: Rise::default(),
            climb: Rise::default(),
            incline_offset: self.incline_offset(),
            id: RunId::from_u128(
                (u128::from(self.now.0) << 64) | u128::from(self.runs_saved.saturating_add(1)),
            ),
            kept_at: Duration::ZERO,
        }
    }

    pub(super) fn start_free_run(&mut self) {
        if self.safety.due || self.run.is_some() || !self.linked() {
            return;
        }
        self.notice = None;
        self.start_wanted = false;
        self.run = Some(self.new_run(None));
    }

    pub(super) fn start_selected(&mut self) {
        if self.safety.due || self.run.is_some() {
            return;
        }
        if !self.linked() {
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
            no_target: false,
            sent_incline: None,
            hill_limits: Vec::new(),
        })));
    }

    /// Confirms the start sheet. A workout that asks for more than the user's limits is
    /// confirmed like any other: the belt controller holds every target at the lower of the
    /// limit and the machine's maximum, and the sheet has said so.
    pub(super) fn confirm_start(&mut self) {
        if self.belt.gate() != GateState::Open || !self.session_ready() {
            return;
        }
        if let Some(w) = self.workout_mut() {
            w.confirmed = true;
        }
    }

    pub(super) fn cancel_start(&mut self) {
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

    /// Whether the screen that waits for the belt can start it: the run waits for nothing else,
    /// and the machine takes Start as far as known.
    pub(super) fn can_start_belt(&self) -> bool {
        self.can_request()
            && self
                .run
                .as_ref()
                .is_some_and(|run| !run.stopping && !run.held_by_user)
            && !self.belt.machine().belt_running()
            && self.belt.can_start()
    }

    /// The Start asked for on the screen that waits for the belt is over, one way or the other.
    pub(super) fn start_over(&mut self) {
        if let Some(run) = &mut self.run {
            run.start_asked = None;
        }
    }

    /// Target requests come from the run screen only, and not while its start sheet is open.
    /// During a control test the run screen is not shown: its script asks, not the user.
    pub(super) fn can_request(&self) -> bool {
        !self.check.is_testing()
            && self
                .run
                .as_ref()
                .is_some_and(|r| r.workout.as_ref().is_none_or(|w| w.confirmed))
    }

    /// The workout of the open run, if it has one.
    pub(super) fn workout_mut(&mut self) -> Option<&mut WorkoutRun> {
        self.run.as_mut()?.workout.as_mut()
    }

    /// A workout that has started and is not over.
    pub(super) fn active_workout(&mut self) -> Option<&mut WorkoutRun> {
        self.run
            .as_mut()
            .filter(|r| !r.stopping)
            .and_then(|r| r.workout.as_mut())
            .filter(|w| {
                w.confirmed
                    && matches!(w.engine.phase(), EnginePhase::Running | EnginePhase::Paused)
            })
    }

    /// The ramp lead for a workout, from the "Ramp lead" setting, the ramp rate and the highest
    /// speed the belt controller would write; `None` while the setting is off.
    pub(super) fn ramp_lead(&self) -> Option<RampLead> {
        self.settings.ramp_lead.then(|| RampLead {
            speed_limit: self.belt.speed_bounds().ok().map(|b| b.highest().speed()),
            ..RampLead::new(RampRate::from_centi_kmh_per_s(self.settings.ramp_rate))
        })
    }

    /// Hands the current ramp lead to a running workout's engine.
    pub(super) fn update_ramp_lead(&mut self) {
        let lead = self.ramp_lead();
        if let Some(w) = self.workout_mut() {
            w.engine.set_ramp_lead(lead);
        }
    }

    pub(super) fn timers_should_run(&self) -> bool {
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
        let known =
            self.linked() && (self.belt.gate() == GateState::Open || !self.belt.may_carry_on());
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
    pub(super) fn sync_timers(&mut self) {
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

    pub(super) fn engine_events(&mut self, events: Vec<EngineEvent>) {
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
                    // In a step without a target the speed is the runner's: the step's own is
                    // sent anew when one begins, and the next step's when it is over, also
                    // when the workout asked for the same speed before.
                    let no_target = matches!(info.target, Target::NoTarget { .. });
                    if let Some(w) = self.workout_mut()
                        && (std::mem::replace(&mut w.no_target, no_target) || no_target)
                    {
                        w.sent_speed = None;
                    }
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

    pub(super) fn flash(&mut self, lap: fennecpace_core::session::Lap) {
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

    /// Hands the current step's targets to the belt controller, each once (confirm before a plan
    /// first changes the belt: only after the start confirmation).
    pub(super) fn push_targets(&mut self) {
        let mut intents = Vec::new();
        let mut planned = None;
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
                    planned = Some(incline);
                }
                Some(_) => {}
                None => w.sent_incline = None,
            }
        }
        intents.extend(planned.map(|i| Intent::SetIncline(self.console_incline(i))));
        let asked = self.journal.scope(&IntentSource::Workout);
        for intent in intents {
            self.intent_to_belt(intent);
        }
        self.journal.scope(&asked);
    }

    /// Hands the store a copy of the open run every [`KEEP_RUN_EVERY`].
    pub(super) fn keep_run(&mut self) {
        // The run of a control test is not a run of the user's.
        if self.check.is_testing() {
            return;
        }
        let Some(run) = &mut self.run else {
            return;
        };
        let active = run.recorder.summary().active_time;
        if active < run.kept_at.saturating_add(KEEP_RUN_EVERY) {
            return;
        }
        run.kept_at = active;
        let copy = stored(run, self.now);
        self.out.push(Command::KeepRun(Box::new(copy)));
    }

    /// Stop (safety rule: Stop is always on screen during a run): passed to the belt controller in
    /// every state, run or not. The run does not wait for a belt the app has no hold on: see
    /// [`Self::stop_is_up_to_the_user`].
    pub(super) fn stop(&mut self) {
        let again = self.run.as_ref().is_some_and(|run| run.stopping);
        self.stop_belt();
        if self.stop_is_up_to_the_user(again) {
            self.finish_run(true);
        }
    }

    /// The Stop itself. Closing the window uses it directly: there the close decides when the
    /// run ends.
    pub(super) fn stop_belt(&mut self) {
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
                && ends_a_step(&mut w.engine)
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
        if !self.linked() {
            return run.beyond_control;
        }
        let idle = self.belt.stop_state() == StopState::Idle;
        let silent = self.since_data.is_none_or(|age| age > DATA_STALE_AFTER);
        again && (idle || silent)
    }

    /// Ends the run; saves it if `save` and anything was recorded.
    ///
    /// A saved run then has its summary on screen ([`view::FinishedView`]) until
    /// [`UiIntent::FinishRun`] or [`UiIntent::DiscardRun`]: no run is open meanwhile, nothing is
    /// sent to the belt, and no new run starts. The run is in the store from here on, so the
    /// app going away on the summary loses nothing. A run with nothing recorded, the run of a
    /// control test, and a run ended by closing the window have no summary.
    pub(super) fn finish_run(&mut self, save: bool) {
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
            if !run.kept_at.is_zero() {
                self.out.push(Command::ForgetKeptRun(run.id));
            }
            return;
        }
        self.runs_saved = self.runs_saved.saturating_add(1);
        let id = run.id;
        let stored = stored(&run, self.now);
        self.out.push(Command::SaveRun(Box::new(stored.clone())));
        // The store drops the oldest file beyond the bound itself, after saving.
        let _dropped = self.history.add(stored);
        if matches!(self.closing, Closing::No | Closing::Asking { .. }) {
            // Ended by itself while the sheet asked: the window stays open, the sheet goes.
            // The run is saved; its summary stays on screen until Finish or Discard. Being
            // closed or killed there loses nothing.
            self.finished = Some(FinishedRun {
                id,
                workout: run.workout.is_some(),
                belt_may_move,
            });
        } else {
            // The window is closing: nobody is there to read a summary.
            self.navigate(Page::History);
        }
    }
}

/// `run` as the store keeps it, ended at `now`.
///
/// A run that ends without a Stop (the link is gone, the window closes) or that is only copied
/// has a step in progress: it ends here, on a copy, exactly as a Stop ends it. Otherwise the
/// stored plan would name the step before it and its laps would miss one.
pub(super) fn stored(run: &RunState, now: UnixMillis) -> StoredRun {
    let workout = run.workout.as_ref();
    let mut recorder = run.recorder.clone();
    let engine = workout.map(|w| {
        let mut engine = w.engine.clone();
        if ends_a_step(&mut engine) {
            let _lap = recorder.lap(LapTrigger::Step);
        }
        engine
    });
    let record = recorder.finish(run.id, now, workout.map(|w| w.workout.id));
    StoredRun::new(
        record,
        RunFacts {
            start: run.started_at,
            utc_offset: run.utc_offset,
            name: workout.map_or_else(|| "Free run".to_owned(), |w| w.workout.name.clone()),
            simulated: run.simulated,
            ascent_m: run.climbed().map(|deci| deci / 10),
            kcal: run.kcal.total(),
            link_lost: run.link_lost,
            pauses: run.pauses.clone(),
            plan: workout.zip(engine).map(|(w, engine)| {
                let snapshot = engine.snapshot();
                history::RunPlan {
                    blocks: w.workout.blocks.clone(),
                    steps_done: snapshot.steps_done,
                    steps: snapshot.total_steps,
                    completed: engine.phase() == EnginePhase::Finished(FinishReason::Completed),
                }
            }),
        },
    )
}

/// Stops `engine`. Whether that ended a step in progress, which is then a lap of its own.
fn ends_a_step(engine: &mut Engine) -> bool {
    engine.stop().is_ok_and(|events| {
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::StepEnded(_)))
    })
}
