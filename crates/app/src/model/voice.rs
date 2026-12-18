//! Voice cues: the sentences the app says during a workout, as plain text.
//!
//! Pure like the rest of the model: no clock, no audio. [`Voice`] takes the workout engine's
//! events and the warnings of the cue tracker and hands back what to say; the platform's
//! [`crate::speech::Speaker`] says it. Nothing here reaches the belt, and nothing comes back
//! from the speaker.
//!
//! # What is said
//!
//! | Event | Sentence |
//! |---|---|
//! | the engine announces the next step (10 s ahead) | "Next: 1 minute at 4 minutes 30 per kilometre." |
//! | a step starts (on time, by Skip, the first) | "Recover, 3 minutes at 9 kilometres per hour." |
//! | a new round of a repeat starts | "Repeat 3 of 10. Work, 1 minute at …" |
//! | the last step announces the end | "Next: finish." |
//! | the workout is complete | "Workout complete." |
//! | the link to the treadmill is lost | "Treadmill connection lost." |
//! | the console overrode the speed or incline | "Speed changed on the treadmill." |
//!
//! A free run has no steps, so only the warnings are said. Pause and resume have no cue and
//! are not said; neither are laps, the countdown and "at speed" (their tones stay). Heart
//! rate has no cue and is never said.
//!
//! # What the user chose to hear
//!
//! Every sentence is queued with its [`Message`], and every message belongs to exactly one
//! [`VoiceCategory`] (an exhaustive match, so a new message does not build without one). The
//! user switches categories on and off in Settings ([`VoiceMessages`]); [`Voice::take`] drops
//! the sentences of the categories switched off, in this one place. The master switch "Voice
//! cues" sits above it and wins. A category only silences speech: the tones and the on-screen
//! notices of the same event are unchanged, and a dropped sentence gives its update's optional
//! tone back ([`tone_beside_voice`] sees that nothing is said).
//!
//! The target is said as the step was written: a pace as a pace, a speed as a speed, in the
//! user's units. Numbers are written so a speech engine reads them right: no "4:30", no unit
//! symbols, "minus" for a decline.
//!
//! # Voice and tones
//!
//! In an update where something is said, the optional tone of that update is dropped, so the
//! two never overlap ([`tone_beside_voice`]). A mandatory tone (the countdown before a faster
//! step, a faster step's start, speeding up, warnings) always sounds.

use std::time::Duration;

use fennecpace_core::cues::{Cue, Sounded};
use fennecpace_core::units::{Distance, Incline, Pace, Speed, div_km_per_mile, times_km_per_mile};
use fennecpace_core::workout::engine::{Event, FinishReason, StepInfo};
use fennecpace_core::workout::model::{StepEnd, StepKind, Target};

use serde::{Deserialize, Serialize};

use super::toasts::Axis;
use super::types::Units;

/// What a sentence says: every sentence the voice queues is one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Message {
    /// A step starts: "Recover, 3 minutes at 9 kilometres per hour."
    StepStart,
    /// The next step, 10 s ahead: "Next: 1 minute at 4 minutes 30 per kilometre."
    NextStep,
    /// The last step announces the end: "Next: finish."
    NextFinish,
    /// The workout is complete: "Workout complete."
    WorkoutComplete,
    /// The link to the treadmill is lost: "Treadmill connection lost."
    LinkLost,
    /// The console changed the speed: "Speed changed on the treadmill."
    ConsoleSpeed,
    /// The console changed the incline: "Incline changed on the treadmill."
    ConsoleIncline,
}

impl Message {
    /// Every message.
    pub const ALL: [Self; 7] = [
        Self::StepStart,
        Self::NextStep,
        Self::NextFinish,
        Self::WorkoutComplete,
        Self::LinkLost,
        Self::ConsoleSpeed,
        Self::ConsoleIncline,
    ];

    /// The category the user switches this message with. Exhaustive on purpose: a new message
    /// needs its category before it builds.
    #[must_use]
    pub const fn category(self) -> VoiceCategory {
        match self {
            Self::LinkLost => VoiceCategory::ConnectionLost,
            Self::NextStep => VoiceCategory::NextStep,
            Self::StepStart => VoiceCategory::StepStart,
            Self::NextFinish | Self::WorkoutComplete => VoiceCategory::EndOfWorkout,
            Self::ConsoleSpeed | Self::ConsoleIncline => VoiceCategory::TreadmillChanges,
        }
    }
}

/// A group of messages the user switches on or off as one, named by what is heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VoiceCategory {
    /// "Treadmill connection lost."
    ConnectionLost,
    /// "Next: …" ahead of each step.
    NextStep,
    /// Each step as it starts.
    StepStart,
    /// "Next: finish." and "Workout complete."
    EndOfWorkout,
    /// "Speed changed on the treadmill.", "Incline changed on the treadmill."
    TreadmillChanges,
}

impl VoiceCategory {
    /// Every category in the order Settings lists them: the connection first.
    pub const ALL: [Self; 5] = [
        Self::ConnectionLost,
        Self::NextStep,
        Self::StepStart,
        Self::EndOfWorkout,
        Self::TreadmillChanges,
    ];

    /// The stored key (in `voice-messages` of the settings file). Persisted: never renamed.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::ConnectionLost => "connection-lost",
            Self::NextStep => "next-step",
            Self::StepStart => "step-start",
            Self::EndOfWorkout => "end-of-workout",
            Self::TreadmillChanges => "treadmill-changes",
        }
    }

    /// The row's title in Settings.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::ConnectionLost => "Connection lost",
            Self::NextStep => "Next step",
            Self::StepStart => "Step start",
            Self::EndOfWorkout => "End of workout",
            Self::TreadmillChanges => "Changes on the treadmill",
        }
    }

    /// The row's one line in Settings: what is said, and when.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::ConnectionLost => {
                "\"Treadmill connection lost.\" The warning tone and the notice on screen stay either way."
            }
            Self::NextStep => "\"Next: 1 minute at 4:30 per kilometre.\" 10 seconds before a step.",
            Self::StepStart => {
                "\"Recover, 3 minutes at 9 kilometres per hour.\" As each step starts."
            }
            Self::EndOfWorkout => "\"Next: finish.\" and \"Workout complete.\"",
            Self::TreadmillChanges => {
                "\"Speed changed on the treadmill.\" When speed or incline is changed on the treadmill itself."
            }
        }
    }

    /// Whether the category is said before the user chooses. Everything is, except the
    /// changes made on the treadmill: the user made them and sees them, so saying them back
    /// was found to be too much.
    #[must_use]
    pub const fn default_on(self) -> bool {
        match self {
            Self::ConnectionLost | Self::NextStep | Self::StepStart | Self::EndOfWorkout => true,
            Self::TreadmillChanges => false,
        }
    }

    /// The category at this place in [`Self::ALL`]; `None` outside.
    #[must_use]
    pub fn from_index(index: i32) -> Option<Self> {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }
}

/// Which categories are said, as stored in the settings file (`"voice-messages"`). A file
/// without the object or without a key loads that category's default; unknown keys are
/// ignored. The master switch "Voice cues" ([`super::settings::Settings::voice_cues`]) wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct VoiceMessages {
    /// [`VoiceCategory::ConnectionLost`].
    pub connection_lost: bool,
    /// [`VoiceCategory::NextStep`].
    pub next_step: bool,
    /// [`VoiceCategory::StepStart`].
    pub step_start: bool,
    /// [`VoiceCategory::EndOfWorkout`].
    pub end_of_workout: bool,
    /// [`VoiceCategory::TreadmillChanges`].
    pub treadmill_changes: bool,
}

impl Default for VoiceMessages {
    fn default() -> Self {
        Self {
            connection_lost: VoiceCategory::ConnectionLost.default_on(),
            next_step: VoiceCategory::NextStep.default_on(),
            step_start: VoiceCategory::StepStart.default_on(),
            end_of_workout: VoiceCategory::EndOfWorkout.default_on(),
            treadmill_changes: VoiceCategory::TreadmillChanges.default_on(),
        }
    }
}

impl VoiceMessages {
    /// Every category on.
    pub const ALL_ON: Self = Self {
        connection_lost: true,
        next_step: true,
        step_start: true,
        end_of_workout: true,
        treadmill_changes: true,
    };

    /// Whether `category` is said.
    #[must_use]
    pub const fn is_on(&self, category: VoiceCategory) -> bool {
        match category {
            VoiceCategory::ConnectionLost => self.connection_lost,
            VoiceCategory::NextStep => self.next_step,
            VoiceCategory::StepStart => self.step_start,
            VoiceCategory::EndOfWorkout => self.end_of_workout,
            VoiceCategory::TreadmillChanges => self.treadmill_changes,
        }
    }

    /// Switches `category` on or off.
    pub const fn set(&mut self, category: VoiceCategory, on: bool) {
        match category {
            VoiceCategory::ConnectionLost => self.connection_lost = on,
            VoiceCategory::NextStep => self.next_step = on,
            VoiceCategory::StepStart => self.step_start = on,
            VoiceCategory::EndOfWorkout => self.end_of_workout = on,
            VoiceCategory::TreadmillChanges => self.treadmill_changes = on,
        }
    }
}

/// A cue switch whose Off takes a safety warning away: switching it off asks first (a `Sheet`
/// in Settings), switching it on does not. Only the spoken "Treadmill connection lost." counts:
/// the warning tones always sound and have no switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyMute {
    /// The master switch "Voice cues", while "Connection lost" is said.
    VoiceCues,
    /// The category "Connection lost".
    ConnectionLost,
}

impl SafetyMute {
    /// The sheet's title.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::VoiceCues => "Switch off voice cues?",
            Self::ConnectionLost => "Switch off the connection lost voice cue?",
        }
    }

    /// The sheet's text: what the user will no longer be told.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::VoiceCues => {
                "FennecPace will no longer speak, so it will not say \"Treadmill connection lost.\" when it loses the treadmill during a run. The belt may still be moving then, and only the console or the safety key stops it. The warning tone and the notice on screen stay."
            }
            Self::ConnectionLost => {
                "FennecPace will no longer say \"Treadmill connection lost.\" when it loses the treadmill during a run. The belt may still be moving then, and only the console or the safety key stops it. The warning tone and the notice on screen stay."
            }
        }
    }
}

/// A blocking safety notice, as far as it is said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warning {
    /// No usable link to the treadmill.
    LinkLost,
    /// The console changed a target.
    Console(Axis),
}

/// The spoken cues of one run. See the [module documentation](self).
#[derive(Debug, Clone, Default)]
pub struct Voice {
    /// Sentences since the last [`Self::take`], in order, each with what it says.
    pending: Vec<(Message, String)>,
    /// The repeat round (block, round) of the current step, to say a new round once.
    round: Option<RoundKey>,
}

impl Voice {
    /// A voice for a new run.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Turns the engine's events into sentences, in order.
    pub fn engine_events(&mut self, events: &[Event], units: Units) {
        for event in events {
            match *event {
                Event::StepStarted(info) => {
                    let round = round_of(&info);
                    let new_round = round.is_some() && round != self.round;
                    self.round = round;
                    self.say(Message::StepStart, step_sentence(&info, new_round, units));
                }
                Event::NextStep(next) => {
                    let new_round = next
                        .as_ref()
                        .is_some_and(|n| round_of(n).is_some() && round_of(n) != self.round);
                    let message = if next.is_some() {
                        Message::NextStep
                    } else {
                        Message::NextFinish
                    };
                    self.say(message, next_sentence(next.as_ref(), new_round, units));
                }
                Event::Finished(FinishReason::Completed) => {
                    self.say(Message::WorkoutComplete, WORKOUT_COMPLETE.to_owned());
                }
                Event::Finished(FinishReason::Stopped) => self.pending.clear(),
                Event::StepEnded(_) | Event::Countdown(_) | Event::Paused | Event::Resumed => {}
            }
        }
    }

    /// A blocking safety notice appeared.
    pub fn warning(&mut self, warning: Warning) {
        self.say(warning.message(), warning_sentence(warning).to_owned());
    }

    fn say(&mut self, message: Message, text: String) {
        self.pending.push((message, text));
    }

    /// Everything to say since the last call whose category is in `chosen`, as one text;
    /// `None` if there is nothing. The rest is dropped, never kept for later. The one place
    /// where the user's choice of categories applies.
    pub fn take(&mut self, chosen: &VoiceMessages) -> Option<String> {
        let said: Vec<String> = self
            .pending
            .drain(..)
            .filter(|(message, _)| chosen.is_on(message.category()))
            .map(|(_, text)| text)
            .collect();
        (!said.is_empty()).then(|| said.join(" "))
    }
}

/// The tone to play in an update where `spoke` tells whether something is said: an optional
/// tone gives way to the voice, a mandatory one always sounds.
#[must_use]
pub fn tone_beside_voice(sounded: Option<Sounded>, spoke: bool) -> Option<Cue> {
    sounded.filter(|s| s.mandatory || !spoke).map(|s| s.cue)
}

impl Warning {
    /// What the warning's sentence says.
    #[must_use]
    pub const fn message(self) -> Message {
        match self {
            Self::LinkLost => Message::LinkLost,
            Self::Console(Axis::Speed) => Message::ConsoleSpeed,
            Self::Console(Axis::Incline) => Message::ConsoleIncline,
        }
    }
}

/// Settings, under the voice cues switch, when the platform cannot speak and has nothing to
/// install for it.
pub const TEXT_UNAVAILABLE: &str = "Not available on this device yet";

/// Said when the last step ended on its own.
pub const WORKOUT_COMPLETE: &str = "Workout complete.";

/// The sentence of a warning.
#[must_use]
pub const fn warning_sentence(warning: Warning) -> &'static str {
    match warning {
        Warning::LinkLost => "Treadmill connection lost.",
        Warning::Console(Axis::Speed) => "Speed changed on the treadmill.",
        Warning::Console(Axis::Incline) => "Incline changed on the treadmill.",
    }
}

/// What tells one round from the next: the group, its round, and the round of the outer group
/// around it (round 1 of a repeat group comes again in each of those).
type RoundKey = (usize, Option<usize>, u32, u32);

fn round_of(info: &StepInfo) -> Option<RoundKey> {
    info.repeat
        .map(|r| (r.block, r.member, r.outer.map_or(0, |o| o.round), r.round))
}

/// "Repeat 3 of 10".
fn repeat_words(info: &StepInfo) -> Option<String> {
    info.repeat
        .map(|r| format!("repeat {} of {}", r.round, r.rounds))
}

/// The sentence for a step that starts: "Recover, 3 minutes at 9 kilometres per hour.",
/// after "Repeat 3 of 10." when `new_round`.
#[must_use]
pub fn step_sentence(info: &StepInfo, new_round: bool, units: Units) -> String {
    let repeat = new_round
        .then(|| repeat_words(info))
        .flatten()
        .map(|r| format!("{}. ", capitalized(&r)))
        .unwrap_or_default();
    let body = body(info, units);
    let main = match (kind_words(info.kind), body.is_empty()) {
        (Some(kind), true) => kind.to_owned(),
        (Some(kind), false) => format!("{kind}, {body}"),
        (None, false) => capitalized(&body),
        (None, true) => "Next step".to_owned(),
    };
    format!("{repeat}{main}.")
}

/// The announcement of the next step: "Next: 1 minute at 4 minutes 30 per kilometre.";
/// "Next: finish." before the end. A work step is not named; any other kind is. With
/// `new_round` the round comes first.
#[must_use]
pub fn next_sentence(next: Option<&StepInfo>, new_round: bool, units: Units) -> String {
    let Some(info) = next else {
        return "Next: finish.".to_owned();
    };
    let mut clauses = Vec::new();
    if new_round && let Some(repeat) = repeat_words(info) {
        clauses.push(repeat);
    }
    if info.kind != StepKind::Work
        && let Some(kind) = kind_words(info.kind)
    {
        clauses.push(kind.to_lowercase());
    }
    let body = body(info, units);
    if !body.is_empty() {
        clauses.push(body);
    }
    if clauses.is_empty() {
        "Next step.".to_owned()
    } else {
        format!("Next: {}.", clauses.join(", "))
    }
}

/// The name of a kind as said; `None` for "other".
const fn kind_words(kind: StepKind) -> Option<&'static str> {
    match kind {
        StepKind::Warmup => Some("Warm up"),
        StepKind::Work => Some("Work"),
        StepKind::Recover => Some("Recover"),
        StepKind::Cooldown => Some("Cool down"),
        StepKind::Other => None,
    }
}

/// "1 minute at 4 minutes 30 per kilometre, incline 2 percent"; parts the step does not have
/// are left out. Empty for an open step that keeps the speed and the incline.
fn body(info: &StepInfo, units: Units) -> String {
    let end = match info.end {
        StepEnd::Time(time) => Some(duration_words(time)),
        StepEnd::Distance(distance) => Some(distance_words(distance)),
        StepEnd::Open => None,
    };
    let target = target_words(info, units).map(|t| format!("at {t}"));
    let main = [end, target]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    match (info.incline.map(incline_words), main.is_empty()) {
        (Some(incline), true) => incline,
        (Some(incline), false) => format!("{main}, {incline}"),
        (None, _) => main,
    }
}

/// The step's target as written: a pace as a pace, a speed as a speed; a named pace and a
/// pace zone as the pace the belt runs. `None` for a step that keeps the speed or whose pace is unknown.
fn target_words(info: &StepInfo, units: Units) -> Option<String> {
    match info.target {
        Target::Pace(pace) => Some(pace_words(pace, units)),
        Target::Speed(speed) => Some(speed_words(speed, units)),
        Target::Named(_) | Target::Zone { .. } => match info.speed {
            fennecpace_core::workout::target::TargetSpeed::Speed {
                belt_pace: Some(pace),
                ..
            } => Some(pace_words(pace, units)),
            fennecpace_core::workout::target::TargetSpeed::Speed { speed, .. } => {
                Some(speed_words(speed, units))
            }
            fennecpace_core::workout::target::TargetSpeed::Keep
            | fennecpace_core::workout::target::TargetSpeed::Unresolved(_) => None,
        },
        Target::Keep => None,
    }
}

/// "1", "2 seconds": a count and its noun, singular for one.
fn count(n: u64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// "45 seconds", "1 minute", "1 minute 30 seconds", "1 hour 5 minutes"; "0 seconds" for
/// nothing. Parts below a second are dropped.
#[must_use]
pub fn duration_words(time: Duration) -> String {
    let secs = time.as_secs();
    let (hours, minutes, seconds) = (secs / 3600, secs / 60 % 60, secs % 60);
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(count(hours, "hour", "hours"));
    }
    if minutes > 0 {
        parts.push(count(minutes, "minute", "minutes"));
    }
    if seconds > 0 || parts.is_empty() {
        parts.push(count(seconds, "second", "seconds"));
    }
    parts.join(" ")
}

/// "400 metres", "1 kilometre", "1.5 kilometres". Distances are metric in every unit system,
/// as in the workout editor.
#[must_use]
pub fn distance_words(distance: Distance) -> String {
    let m = distance.metres();
    if m < 1000 {
        return count(u64::from(m), "metre", "metres");
    }
    let km = decimal(u64::from(m), 3);
    if m == 1000 {
        format!("{km} kilometre")
    } else {
        format!("{km} kilometres")
    }
}

/// "4 minutes 30 per kilometre", "5 minutes per mile", "45 seconds per kilometre".
#[must_use]
pub fn pace_words(pace: Pace, units: Units) -> String {
    let per_km = u64::from(pace.secs_per_km());
    let (secs, per) = match units {
        Units::Metric => (per_km, "per kilometre"),
        // A u16 pace never overflows.
        Units::Imperial => (times_km_per_mile(per_km).unwrap_or(u64::MAX), "per mile"),
    };
    let (minutes, seconds) = (secs / 60, secs % 60);
    let amount = match (minutes, seconds) {
        (0, s) => count(s, "second", "seconds"),
        (m, 0) => count(m, "minute", "minutes"),
        (m, s) => format!("{} {s}", count(m, "minute", "minutes")),
    };
    format!("{amount} {per}")
}

/// "9 kilometres per hour", "12.5 kilometres per hour", "6.2 miles per hour": one decimal at
/// most, a whole number without one.
#[must_use]
pub fn speed_words(speed: Speed, units: Units) -> String {
    let centi = u64::from(speed.centi_kmh());
    let (centi, one, many) = match units {
        Units::Metric => (centi, "kilometre per hour", "kilometres per hour"),
        // A u16 speed never overflows.
        Units::Imperial => (
            div_km_per_mile(centi).unwrap_or(u64::MAX),
            "mile per hour",
            "miles per hour",
        ),
    };
    let tenths = centi.saturating_add(5) / 10;
    if tenths == 10 {
        format!("1 {one}")
    } else {
        format!("{} {many}", decimal(tenths, 1))
    }
}

/// "incline 2 percent", "incline 2.5 percent", "incline minus 1 percent", "flat".
#[must_use]
pub fn incline_words(incline: Incline) -> String {
    let deci = incline.deci_percent();
    if deci == 0 {
        return "flat".to_owned();
    }
    let sign = if deci < 0 { "minus " } else { "" };
    format!(
        "incline {sign}{} percent",
        decimal(u64::from(deci.unsigned_abs()), 1)
    )
}

/// `value` with `scale` implied decimals, trailing zeros and a bare point dropped.
fn decimal(value: u64, scale: u32) -> String {
    let unit = 10u64.pow(scale);
    let (whole, mut frac) = (value / unit, value % unit);
    if frac == 0 {
        return whole.to_string();
    }
    let mut digits = scale;
    while frac.is_multiple_of(10) {
        frac /= 10;
        digits -= 1;
    }
    let width = usize::try_from(digits).unwrap_or(0);
    format!("{whole}.{frac:0width$}")
}

/// `text` with its first letter in upper case.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests;
