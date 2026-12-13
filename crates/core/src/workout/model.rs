//! The workout model: plain data, no behaviour.
//!
//! A [`Workout`] is a list of [`Block`]s; a block is a single [`Step`] or a [`Repeat`] group of
//! steps. Repeat groups nest one level only in v1, which the types enforce: a [`Repeat`] holds
//! steps, not blocks.
//!
//! Values are stored canonically (seconds, metres, seconds per kilometre). Not modelled yet:
//! the unit the user typed in, kept next to each value so the editor can show it back,
//! and the record metadata (`updatedAt`, deleted flag).
//!
//! Pace targets are converted to belt speed only at run time, by the engine
//! ([`super::target::resolve`]). [`Workout::validate`] is what the builder checks before saving;
//! the engine itself also runs workouts that fail it (zero-length steps pass straight through).

use std::fmt;
use std::num::NonZeroU16;
use std::time::Duration;

use super::zones::ZoneRef;
use crate::units::{Distance, Incline, Pace, Speed};

/// Identifier of a stored workout: a 128-bit UUID value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkoutId(u128);

impl WorkoutId {
    /// Wraps a UUID value.
    #[must_use]
    pub const fn from_u128(uuid: u128) -> Self {
        Self(uuid)
    }

    /// Returns the UUID value.
    #[must_use]
    pub const fn as_u128(self) -> u128 {
        self.0
    }
}

/// Identifier of a named pace (Easy, Steady, Tempo, ...): a 128-bit UUID value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaceId(u128);

impl PaceId {
    /// Wraps a UUID value.
    #[must_use]
    pub const fn from_u128(uuid: u128) -> Self {
        Self(uuid)
    }

    /// Returns the UUID value.
    #[must_use]
    pub const fn as_u128(self) -> u128 {
        self.0
    }
}

/// A complete workout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workout {
    /// Stable identifier.
    pub id: WorkoutId,
    /// Name shown in the plan list.
    pub name: String,
    /// Blocks in the order they run.
    pub blocks: Vec<Block>,
}

/// One entry of a workout: a single step or a repeat group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A single step.
    Step(Step),
    /// A group of steps run several times.
    Repeat(Repeat),
}

/// A group of steps run `count` times in a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repeat {
    /// Number of rounds. At least one.
    pub count: NonZeroU16,
    /// Steps of one round, in order.
    pub steps: Vec<Step>,
    /// Drop the trailing [`StepKind::Recover`] step of the last round when the workout is
    /// flattened. Defaults to on in the builder: the reference workout only adds up with the last
    /// recovery skipped.
    pub skip_last_recovery: bool,
}

/// One step: what kind it is, when it ends, and what the belt should do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Role of the step in the workout.
    pub kind: StepKind,
    /// When the step ends.
    pub end: StepEnd,
    /// Speed or pace the step asks for.
    pub target: Target,
    /// Incline for the step. `None` keeps the current incline.
    pub incline: Option<Incline>,
    /// Free text shown during the step.
    pub note: Option<String>,
}

/// Role of a step. Used for display, cues, and *skip last recovery*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepKind {
    /// Warm-up.
    Warmup,
    /// Work interval.
    Work,
    /// Recovery between work intervals.
    Recover,
    /// Cool-down.
    Cooldown,
    /// Anything else.
    Other,
}

/// When a step ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepEnd {
    /// After this much time.
    Time(Duration),
    /// After this distance, measured by the treadmill's reported total distance.
    Distance(Distance),
    /// When the user presses Skip.
    Open,
}

/// What a step asks the belt to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// Run at this pace. Converted to a belt speed at run time.
    Pace(Pace),
    /// Run at the pace currently stored under this name.
    Named(PaceId),
    /// Run at this belt speed.
    Speed(Speed),
    /// Run in this pace zone: at the middle of the zone's range
    /// ([`PaceRange::mid_speed`](super::zones::PaceRange::mid_speed)).
    ///
    /// The model holds no zone table. Whoever owns the zones writes the zone's current speed
    /// into `speed` before the workout is shown or run, so the step always has a speed of its
    /// own: a zone that no longer exists leaves the step at the last speed it had.
    Zone {
        /// The zone asked for.
        zone: ZoneRef,
        /// The zone's speed when the step was last prepared, in 0.01 km/h and not yet on a
        /// machine's speed grid.
        speed: Speed,
    },
    /// Keep whatever speed the belt is at.
    Keep,
}

impl Step {
    /// A step with no incline change and no note.
    #[must_use]
    pub const fn new(kind: StepKind, end: StepEnd, target: Target) -> Self {
        Self {
            kind,
            end,
            target,
            incline: None,
            note: None,
        }
    }

    /// The same step with an incline.
    #[must_use]
    pub fn with_incline(mut self, incline: Incline) -> Self {
        self.incline = Some(incline);
        self
    }
}

/// Where a step sits in a [`Workout`], for highlighting the offending step in the builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StepRef {
    /// Index into [`Workout::blocks`].
    pub block: usize,
    /// Index into [`Repeat::steps`] when the block is a repeat group, `None` for a single step.
    pub step: Option<usize>,
}

/// Why a workout cannot be saved or started from the builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkoutError {
    /// The workout has no blocks.
    Empty,
    /// A repeat group has no steps.
    EmptyRepeat {
        /// Index into [`Workout::blocks`].
        block: usize,
    },
    /// A step ends after zero time or zero distance.
    ZeroLengthStep(StepRef),
    /// A step targets a pace of 0 s/km, which has no belt speed.
    ZeroPace(StepRef),
}

impl fmt::Display for WorkoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("workout has no steps"),
            Self::EmptyRepeat { block } => write!(f, "repeat group {block} has no steps"),
            Self::ZeroLengthStep(at) => write!(f, "step {at} has zero length"),
            Self::ZeroPace(at) => write!(f, "step {at} targets a pace of zero"),
        }
    }
}

impl fmt::Display for StepRef {
    /// Formats as `2` for a single step or `1.3` for step 3 of repeat group 1 (zero-based).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.step {
            Some(step) => write!(f, "{}.{step}", self.block),
            None => write!(f, "{}", self.block),
        }
    }
}

impl std::error::Error for WorkoutError {}

impl Workout {
    /// Checks what the builder must refuse: no steps, an empty repeat group, a zero-length step,
    /// a zero pace. Reports the first problem in workout order.
    ///
    /// # Errors
    ///
    /// The first [`WorkoutError`] found.
    pub fn validate(&self) -> Result<(), WorkoutError> {
        if self.blocks.is_empty() {
            return Err(WorkoutError::Empty);
        }
        for (block, entry) in self.blocks.iter().enumerate() {
            match entry {
                Block::Step(step) => check_step(step, StepRef { block, step: None })?,
                Block::Repeat(repeat) => {
                    if repeat.steps.is_empty() {
                        return Err(WorkoutError::EmptyRepeat { block });
                    }
                    for (index, step) in repeat.steps.iter().enumerate() {
                        check_step(
                            step,
                            StepRef {
                                block,
                                step: Some(index),
                            },
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Every problem [`Self::validate`] checks for, in workout order; empty when the workout
    /// validates. A step that both ends after zero length and targets a zero pace gives both,
    /// the length first. The first entry is what [`Self::validate`] reports.
    #[must_use]
    pub fn problems(&self) -> Vec<WorkoutError> {
        let mut problems = Vec::new();
        if self.blocks.is_empty() {
            problems.push(WorkoutError::Empty);
        }
        for (block, entry) in self.blocks.iter().enumerate() {
            match entry {
                Block::Step(step) => {
                    step_problems(step, StepRef { block, step: None }, &mut problems);
                }
                Block::Repeat(repeat) => {
                    if repeat.steps.is_empty() {
                        problems.push(WorkoutError::EmptyRepeat { block });
                    }
                    for (index, step) in repeat.steps.iter().enumerate() {
                        let at = StepRef {
                            block,
                            step: Some(index),
                        };
                        step_problems(step, at, &mut problems);
                    }
                }
            }
        }
        problems
    }
}

fn step_problems(step: &Step, at: StepRef, out: &mut Vec<WorkoutError>) {
    let zero_length = match step.end {
        StepEnd::Time(time) => time.is_zero(),
        StepEnd::Distance(distance) => distance == Distance::ZERO,
        StepEnd::Open => false,
    };
    if zero_length {
        out.push(WorkoutError::ZeroLengthStep(at));
    }
    if step.target == Target::Pace(Pace::from_secs_per_km(0)) {
        out.push(WorkoutError::ZeroPace(at));
    }
}

fn check_step(step: &Step, at: StepRef) -> Result<(), WorkoutError> {
    match step.end {
        StepEnd::Time(time) if time.is_zero() => return Err(WorkoutError::ZeroLengthStep(at)),
        StepEnd::Distance(distance) if distance == Distance::ZERO => {
            return Err(WorkoutError::ZeroLengthStep(at));
        }
        _ => {}
    }
    if step.target == Target::Pace(Pace::from_secs_per_km(0)) {
        return Err(WorkoutError::ZeroPace(at));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(end: StepEnd) -> Step {
        Step::new(StepKind::Work, end, Target::Keep)
    }

    fn workout(blocks: Vec<Block>) -> Workout {
        Workout {
            id: WorkoutId::from_u128(1),
            name: String::new(),
            blocks,
        }
    }

    fn repeat(steps: Vec<Step>) -> Block {
        Block::Repeat(Repeat {
            count: NonZeroU16::MIN,
            steps,
            skip_last_recovery: true,
        })
    }

    #[test]
    fn a_plain_workout_validates() {
        let w = workout(vec![Block::Step(step(StepEnd::Open))]);
        assert_eq!(w.validate(), Ok(()));
    }

    #[test]
    fn empty_workout_is_rejected() {
        assert_eq!(workout(vec![]).validate(), Err(WorkoutError::Empty));
    }

    #[test]
    fn repeat_without_steps_is_rejected() {
        let w = workout(vec![Block::Step(step(StepEnd::Open)), repeat(vec![])]);
        assert_eq!(w.validate(), Err(WorkoutError::EmptyRepeat { block: 1 }));
    }

    #[test]
    fn zero_time_step_is_rejected() {
        let w = workout(vec![Block::Step(step(StepEnd::Time(Duration::ZERO)))]);
        let at = StepRef {
            block: 0,
            step: None,
        };
        assert_eq!(w.validate(), Err(WorkoutError::ZeroLengthStep(at)));
    }

    #[test]
    fn zero_distance_step_in_a_repeat_is_rejected() {
        let ok = step(StepEnd::Time(Duration::from_secs(1)));
        let w = workout(vec![repeat(vec![
            ok,
            step(StepEnd::Distance(Distance::ZERO)),
        ])]);
        let at = StepRef {
            block: 0,
            step: Some(1),
        };
        assert_eq!(w.validate(), Err(WorkoutError::ZeroLengthStep(at)));
        assert_eq!(at.to_string(), "0.1");
    }

    #[test]
    fn zero_pace_is_rejected() {
        let mut s = step(StepEnd::Open);
        s.target = Target::Pace(Pace::from_secs_per_km(0));
        let w = workout(vec![Block::Step(s)]);
        let at = StepRef {
            block: 0,
            step: None,
        };
        assert_eq!(w.validate(), Err(WorkoutError::ZeroPace(at)));
    }

    #[test]
    fn problems_of_a_valid_workout_are_empty() {
        let w = workout(vec![Block::Step(step(StepEnd::Open))]);
        assert_eq!(w.problems(), []);
    }

    #[test]
    fn problems_of_an_empty_workout_is_only_empty() {
        assert_eq!(workout(vec![]).problems(), [WorkoutError::Empty]);
    }

    #[test]
    fn problems_lists_every_problem_in_workout_order() {
        let mut zero_pace = step(StepEnd::Open);
        zero_pace.target = Target::Pace(Pace::from_secs_per_km(0));
        let w = workout(vec![
            Block::Step(step(StepEnd::Time(Duration::ZERO))),
            repeat(vec![]),
            repeat(vec![
                step(StepEnd::Time(Duration::from_secs(1))),
                step(StepEnd::Distance(Distance::ZERO)),
            ]),
            Block::Step(zero_pace),
        ]);
        let problems = w.problems();
        assert_eq!(
            problems,
            [
                WorkoutError::ZeroLengthStep(StepRef {
                    block: 0,
                    step: None
                }),
                WorkoutError::EmptyRepeat { block: 1 },
                WorkoutError::ZeroLengthStep(StepRef {
                    block: 2,
                    step: Some(1)
                }),
                WorkoutError::ZeroPace(StepRef {
                    block: 3,
                    step: None
                }),
            ]
        );
        assert_eq!(w.validate(), Err(problems[0]));
    }

    #[test]
    fn problems_gives_both_problems_of_one_step() {
        let mut s = step(StepEnd::Distance(Distance::ZERO));
        s.target = Target::Pace(Pace::from_secs_per_km(0));
        let at = StepRef {
            block: 0,
            step: None,
        };
        assert_eq!(
            workout(vec![Block::Step(s)]).problems(),
            [WorkoutError::ZeroLengthStep(at), WorkoutError::ZeroPace(at)]
        );
    }

    #[test]
    fn shortest_nonzero_steps_validate() {
        let w = workout(vec![
            Block::Step(step(StepEnd::Time(Duration::from_nanos(1)))),
            Block::Step(step(StepEnd::Distance(Distance::from_metres(1)))),
        ]);
        assert_eq!(w.validate(), Ok(()));
    }
}
