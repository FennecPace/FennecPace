//! Cues: the beeps and short on-screen states that announce what the belt is about to do.
//!
//! Sans-IO like the rest of the core: [`CueTracker`] has no clock and no audio. The caller hands
//! it the workout engine's [`Event`]s ([`CueTracker::engine_events`]) and the laps the recorder
//! closed ([`CueTracker::lap`]) as they happen, then calls [`CueTracker::update`] once per input
//! with the elapsed time and the state of the run. `update` returns at most one [`Cue`] to sound
//! and keeps a [`CueDisplay`] for the screen, which works without any sound.
//!
//! The tracker only listens. It never reaches the belt and asks nothing of the engine: every
//! cue is derived from state the engine and the belt controller already have.
//!
//! # Rules
//!
//! | Cue | When | Sound |
//! |---|---|---|
//! | [`Cue::Countdown`] 3, 2, 1 | the engine's countdown before a step ends on its own | mandatory before a faster step, else [`CueSettings::countdown_beeps`] |
//! | [`Cue::StepStart`] | a step starts: on time, by Skip, and the first step | mandatory when the step is faster than the one before, else as the countdown |
//! | [`Cue::SpeedingUp`] | the engine starts asking for the next step's speed ahead of the boundary (ramp lead) | mandatory |
//! | [`Cue::AtSpeed`] | the measured belt speed first reaches a goal after a rise of at least [`AT_SPEED_MIN_RISE`] | [`CueSettings::sounds`] |
//! | [`Cue::Lap`] | a manual or an auto lap (step laps have the step start) | [`CueSettings::sounds`] and [`CueSettings::lap_sound`] |
//! | [`Cue::WorkoutDone`] | the last step ended on its own | [`CueSettings::sounds`] |
//! | [`Cue::Warning`] | a blocking safety notice appears (link lost, console override) | mandatory |
//!
//! Mandatory cues ignore every switch in [`CueSettings`]: the plan makes a countdown and beeps
//! before every jump to a fast step mandatory, and the belt never speeds up unannounced.
//! "Faster" compares the planned speeds of the two steps (the measured belt speed where a step
//! keeps the speed); any rise counts.
//!
//! The countdown, and the speed states, are shown on screen whatever the sound settings say.
//!
//! # Edge cases
//!
//! - **One sound per update.** Cues of the same update compete by [`Cue::priority`]: Warning,
//!   then StepStart and WorkoutDone, then SpeedingUp, then Countdown, then AtSpeed, then Lap.
//!   A cue that loses, or that its setting mutes, is dropped, never queued: a late beep would
//!   announce something that is no longer true. A muted cue does not block a lower audible
//!   one. A countdown second that loses still shows on screen.
//! - **Pause** (also a link loss or a reconnect waiting for confirmation: the engine's timers
//!   stop then) cancels the countdown on screen. On resume, if the same step is still current,
//!   the second that was showing sounds and shows again (time and distance left did not change
//!   while paused); the engine goes on with the lower seconds.
//! - **Skip** starts the next step: the countdown ends, StepStart sounds.
//! - **Extend** (+30 s) during a countdown takes it off the screen as soon as the time left is
//!   above the second shown; the engine counts down again before the new end.
//! - **Steps shorter than 3 s** start their countdown below 3 in the same update as their
//!   StepStart, which wins the sound; the remaining seconds follow.
//! - **Open steps** have no countdown (the engine cannot tell their end); Skip still gives
//!   StepStart.
//! - **Time jumping forward** several seconds in one update: the engine reports only the lowest
//!   countdown second reached, and nothing for a step that ended inside the jump; several step
//!   starts or laps in one update give one cue each. The "at speed" state times out on fed
//!   time.
//! - **At speed** arms when the belt goal changes to at least [`AT_SPEED_MIN_RISE`] above the
//!   measured speed, fires once when the measured speed is within one machine speed increment
//!   (at least [`AT_SPEED_MIN_TOLERANCE`]) of the goal, and is dropped when the goal changes to
//!   something that is not such a rise. Never on the way down, never for a smaller change,
//!   never while the run is held (paused, link lost): holding disarms it. Free run and workouts
//!   alike, so a quick-button jump of 1 km/h or more gets it too.

use std::time::Duration;

use crate::units::Speed;
use crate::workout::engine::{Event, FinishReason, Remaining, Snapshot};

/// Smallest rise of the belt goal above the measured speed that gets an [`Cue::AtSpeed`].
pub const AT_SPEED_MIN_RISE: Speed = Speed::from_centi_kmh(100);

/// Smallest tolerance for "at speed"; a coarser machine grid widens it to one increment.
pub const AT_SPEED_MIN_TOLERANCE: Speed = Speed::from_centi_kmh(10);

/// How long the "at speed" state stays on screen.
pub const AT_SPEED_SHOWN: Duration = Duration::from_secs(3);

/// Something to sound. See the [module documentation](self#rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cue {
    /// This many seconds (3, 2 or 1) until the step changes.
    Countdown(u8),
    /// A step started.
    StepStart,
    /// The belt starts speeding up for the next step ahead of the boundary.
    SpeedingUp,
    /// The belt reached the speed it was rising to.
    AtSpeed,
    /// A manual or an auto lap.
    Lap,
    /// The workout is complete.
    WorkoutDone,
    /// A blocking safety notice appeared.
    Warning,
}

impl Cue {
    /// Rank when several cues fall into the same update; the highest sounds.
    #[must_use]
    pub const fn priority(self) -> u8 {
        match self {
            Self::Warning => 6,
            Self::StepStart | Self::WorkoutDone => 5,
            Self::SpeedingUp => 4,
            Self::Countdown(_) => 3,
            Self::AtSpeed => 2,
            Self::Lap => 1,
        }
    }
}

/// A cue to sound, and whether it is mandatory: a mandatory cue sounds whatever the switches
/// say, and nothing (a spoken cue included) may take its place. See
/// [`CueTracker::update_sounded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sounded {
    /// The cue.
    pub cue: Cue,
    /// It sounds regardless of [`CueSettings`].
    pub mandatory: bool,
}

/// The user's switches for the optional cues. Mandatory cues ignore them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CueSettings {
    /// Master switch of the optional sounds.
    pub sounds: bool,
    /// Countdown and step start before a step that is not faster.
    pub countdown_beeps: bool,
    /// A beep on manual and auto laps.
    pub lap_sound: bool,
}

impl Default for CueSettings {
    /// Everything on.
    fn default() -> Self {
        Self {
            sounds: true,
            countdown_beeps: true,
            lap_sound: true,
        }
    }
}

/// A short state of the speed to show next to the measured speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SpeedNote {
    /// Nothing to say.
    #[default]
    None,
    /// The belt is speeding up for the next step (ramp lead).
    SpeedingUp,
    /// The belt just reached the speed it was rising to.
    AtSpeed,
}

/// What the screen shows of the cues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CueDisplay {
    /// The countdown second (3, 2 or 1) before the step changes, if counting down.
    pub countdown: Option<u8>,
    /// The speed state.
    pub speed_note: SpeedNote,
}

/// The state of the run for one [`CueTracker::update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CueInput {
    /// Time since the previous update; zero for inputs that bring no time.
    pub elapsed: Duration,
    /// The workout engine's snapshot; `None` in a free run.
    pub workout: Option<Snapshot>,
    /// Where the belt is going: the speed the belt controller ramps to, else its accepted
    /// target.
    pub goal_speed: Option<Speed>,
    /// The measured belt speed.
    pub measured_speed: Option<Speed>,
    /// The machine's speed step; zero counts as 0.01 km/h.
    pub speed_increment: Speed,
    /// The run's timers run: the belt runs, the link is up, nothing holds the run.
    pub active: bool,
    /// A blocking safety notice is up.
    pub warning: bool,
    /// The user's switches.
    pub settings: CueSettings,
}

impl Default for CueInput {
    /// No time, no workout, no speeds, held, no warning, default settings.
    fn default() -> Self {
        Self {
            elapsed: Duration::ZERO,
            workout: None,
            goal_speed: None,
            measured_speed: None,
            speed_increment: AT_SPEED_MIN_TOLERANCE,
            active: false,
            warning: false,
            settings: CueSettings::default(),
        }
    }
}

/// Turns run events into cues. See the [module documentation](self).
#[derive(Debug, Clone, Default)]
pub struct CueTracker {
    events: Vec<Event>,
    laps: u32,
    display: CueDisplay,
    /// The countdown second showing when the run was held, and whether it was mandatory.
    held: Option<(u8, bool)>,
    /// The countdown showing is mandatory (before a faster step).
    countdown_mandatory: bool,
    /// Planned speed of the current step; `None` for a step that keeps the speed.
    step_speed: Option<Speed>,
    warning: bool,
    lead: bool,
    lead_reached: bool,
    last_goal: Option<Speed>,
    armed: Option<Speed>,
    at_speed_left: Duration,
}

impl CueTracker {
    /// A tracker for a new run.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the engine's events, in order, as they come. They are acted on at the next
    /// [`Self::update`].
    pub fn engine_events(&mut self, events: &[Event]) {
        self.events.extend_from_slice(events);
    }

    /// A manual or auto lap was closed. Not for step laps: the step start covers those.
    pub const fn lap(&mut self) {
        self.laps = self.laps.saturating_add(1);
    }

    /// What the screen shows.
    #[must_use]
    pub const fn display(&self) -> CueDisplay {
        self.display
    }

    /// Acts on everything since the last update. Returns the cue to sound, if any.
    pub fn update(&mut self, input: &CueInput) -> Option<Cue> {
        self.update_sounded(input).map(|s| s.cue)
    }

    /// [`Self::update`], telling also whether the cue is mandatory.
    pub fn update_sounded(&mut self, input: &CueInput) -> Option<Sounded> {
        let mut offered: Vec<(Cue, bool)> = Vec::new();

        if input.warning && !self.warning {
            offered.push((Cue::Warning, true));
        }
        self.warning = input.warning;

        self.events_to_cues(input, &mut offered);
        self.drop_stale_countdown(input);
        self.track_lead(input, &mut offered);
        self.track_speed(input, &mut offered);

        if std::mem::take(&mut self.laps) > 0 {
            offered.push((Cue::Lap, false));
        }

        self.display.speed_note = if self.lead && !self.lead_reached {
            SpeedNote::SpeedingUp
        } else if !self.at_speed_left.is_zero() {
            SpeedNote::AtSpeed
        } else {
            SpeedNote::None
        };

        offered
            .into_iter()
            .filter(|&(cue, mandatory)| mandatory || audible(cue, input.settings))
            // `max_by_key` keeps the last of equal ones: the most recent cue wins a tie.
            .max_by_key(|&(cue, _)| cue.priority())
            .map(|(cue, mandatory)| Sounded { cue, mandatory })
    }

    fn events_to_cues(&mut self, input: &CueInput, offered: &mut Vec<(Cue, bool)>) {
        let events = std::mem::take(&mut self.events);
        for event in &events {
            match *event {
                Event::StepStarted(info) => {
                    let speed = info.speed.speed();
                    let before = self.step_speed.or(input.measured_speed);
                    let faster = speed.is_some_and(|s| before.is_none_or(|b| s > b));
                    self.step_speed = speed;
                    self.display.countdown = None;
                    self.held = None;
                    offered.push((Cue::StepStart, faster));
                }
                Event::Countdown(second) => {
                    let mandatory = input
                        .workout
                        .is_some_and(|s| next_is_faster(&s, input.measured_speed));
                    self.display.countdown = Some(second);
                    self.countdown_mandatory = mandatory;
                    self.held = None;
                    offered.push((Cue::Countdown(second), mandatory));
                }
                Event::Paused => {
                    self.held = self
                        .display
                        .countdown
                        .take()
                        .map(|second| (second, self.countdown_mandatory));
                }
                Event::Resumed => {
                    if let Some((second, mandatory)) = self.held.take()
                        && countdown_due(input, second)
                    {
                        self.display.countdown = Some(second);
                        self.countdown_mandatory = mandatory;
                        offered.push((Cue::Countdown(second), mandatory));
                    }
                }
                Event::Finished(reason) => {
                    self.display.countdown = None;
                    self.held = None;
                    if reason == FinishReason::Completed {
                        offered.push((Cue::WorkoutDone, false));
                    }
                }
                Event::StepEnded(_) | Event::NextStep(_) => {}
            }
        }
        // Keep the allocation for the next update.
        self.events = events;
        self.events.clear();
    }

    /// A countdown second above the time left is stale: the step was extended.
    fn drop_stale_countdown(&mut self, input: &CueInput) {
        let Some(second) = self.display.countdown else {
            return;
        };
        match input.workout.map(|s| s.step_remaining) {
            Some(Remaining::Time(left)) if left > Duration::from_secs(u64::from(second)) => {
                self.display.countdown = None;
            }
            None => self.display.countdown = None,
            Some(_) => {}
        }
    }

    fn track_lead(&mut self, input: &CueInput, offered: &mut Vec<(Cue, bool)>) {
        let lead = input.workout.and_then(|s| s.lead_speed).is_some();
        if lead && !self.lead {
            self.lead_reached = false;
            offered.push((Cue::SpeedingUp, true));
        }
        if !lead {
            self.lead_reached = false;
        }
        self.lead = lead;
    }

    fn track_speed(&mut self, input: &CueInput, offered: &mut Vec<(Cue, bool)>) {
        self.at_speed_left = self.at_speed_left.saturating_sub(input.elapsed);
        if !input.active {
            // Held: the belt may be standing; start over when the run goes on.
            self.armed = None;
            self.last_goal = None;
            return;
        }
        if input.goal_speed != self.last_goal {
            self.last_goal = input.goal_speed;
            self.armed = match (input.goal_speed, input.measured_speed) {
                (Some(goal), Some(measured))
                    if goal.centi_kmh()
                        >= measured
                            .centi_kmh()
                            .saturating_add(AT_SPEED_MIN_RISE.centi_kmh()) =>
                {
                    Some(goal)
                }
                _ => None,
            };
        }
        let (Some(goal), Some(measured)) = (self.armed, input.measured_speed) else {
            return;
        };
        let tolerance = input
            .speed_increment
            .centi_kmh()
            .max(AT_SPEED_MIN_TOLERANCE.centi_kmh());
        if measured.centi_kmh().saturating_add(tolerance) >= goal.centi_kmh() {
            self.armed = None;
            self.at_speed_left = AT_SPEED_SHOWN;
            if self.lead {
                self.lead_reached = true;
            }
            offered.push((Cue::AtSpeed, false));
        }
    }
}

/// Whether a countdown second held over a pause still applies: the step has a known end and
/// (for a time step) no more than `second` left, so it was not extended while held.
fn countdown_due(input: &CueInput, second: u8) -> bool {
    match input.workout.map(|s| s.step_remaining) {
        Some(Remaining::Time(left)) => {
            !left.is_zero() && left <= Duration::from_secs(u64::from(second))
        }
        Some(Remaining::Distance(_)) => true,
        Some(Remaining::Open) | None => false,
    }
}

/// Whether an optional cue sounds with these settings.
const fn audible(cue: Cue, settings: CueSettings) -> bool {
    match cue {
        Cue::Countdown(_) | Cue::StepStart => settings.sounds && settings.countdown_beeps,
        Cue::Lap => settings.sounds && settings.lap_sound,
        Cue::AtSpeed | Cue::WorkoutDone => settings.sounds,
        Cue::SpeedingUp | Cue::Warning => true,
    }
}

/// Whether the next step is faster than the current one: planned speeds, the measured speed
/// for a current step that keeps the speed. Not when the next step keeps the speed.
fn next_is_faster(snapshot: &Snapshot, measured: Option<Speed>) -> bool {
    let Some(next) = snapshot.next.and_then(|n| n.speed.speed()) else {
        return false;
    };
    let from = snapshot.current.and_then(|c| c.speed.speed()).or(measured);
    from.is_none_or(|f| next > f)
}

#[cfg(test)]
mod tests;
