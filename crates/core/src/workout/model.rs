//! The workout model: plain data, no behaviour.
//!
//! A [`Workout`] is a list of [`Block`]s; a block is a single [`Step`], a [`Repeat`] group of
//! steps, or an [`OuterRepeat`] group of steps and repeat groups ("3 × (4 × (run + recover) +
//! rest)"). Groups nest two levels: a [`Repeat`] holds steps, and an [`OuterRepeat`] inside an
//! [`OuterRepeat`] is refused by [`Workout::validate`] and passed over by the run plan.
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
use std::sync::Arc;
use std::time::Duration;

use super::route::Route;
use super::zones::ZoneRef;
use crate::units::{Distance, Incline, Pace, Speed};

uuid_id!(
    /// Identifier of a stored workout: a 128-bit UUID value.
    WorkoutId
);

uuid_id!(
    /// Identifier of a named pace (Easy, Steady, Tempo, ...): a 128-bit UUID value.
    PaceId
);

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
    /// A group of steps and repeat groups run several times.
    Outer(OuterRepeat),
}

impl Block {
    /// Every step of the block, each once, in workout order.
    #[must_use]
    pub fn steps(&self) -> Vec<&Step> {
        match self {
            Self::Step(step) => vec![step],
            Self::Repeat(repeat) => repeat.steps.iter().collect(),
            Self::Outer(outer) => outer.blocks.iter().flat_map(Self::steps).collect(),
        }
    }

    /// Every step of the block, each once, in workout order, to change.
    pub fn steps_mut(&mut self) -> Vec<&mut Step> {
        match self {
            Self::Step(step) => vec![step],
            Self::Repeat(repeat) => repeat.steps.iter_mut().collect(),
            Self::Outer(outer) => outer.blocks.iter_mut().flat_map(Self::steps_mut).collect(),
        }
    }
}

/// A group of steps and repeat groups run `count` times in a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OuterRepeat {
    /// Number of rounds. At least one.
    pub count: NonZeroU16,
    /// Blocks of one round, in order: steps and [`Repeat`] groups.
    pub blocks: Vec<Block>,
    /// Drop a trailing single [`StepKind::Recover`] step in the last round, as
    /// [`Repeat::skip_last_recovery`] does for a repeat group.
    pub skip_last_recovery: bool,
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
    /// Incline for the step. `None` keeps the current incline, or follows the hills of the
    /// route if the step has one.
    pub incline: Option<Incline>,
    /// Free text shown during the step.
    pub note: Option<String>,
    /// The route the step is run on, from its start. Its length is only the step's first
    /// length: a step that ends earlier leaves the route there, one that goes on stays at the
    /// incline of the route's end.
    pub route: Option<Arc<Route>>,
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

impl StepEnd {
    /// Whether the step has no length: it ends as soon as it starts.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        match self {
            Self::Time(time) => time.is_zero(),
            Self::Distance(distance) => distance.metres() == 0,
            Self::Open => false,
        }
    }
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
    /// No target: the belt slows to the walking speed and is then the runner's to set until the
    /// next step. It never speeds up for this step: a belt that is slower already stays so (see
    /// the [engine](super::engine#no-target)).
    NoTarget {
        /// The walking speed. As with a zone, its owner (the settings) writes the current one in
        /// before the workout is shown or run.
        speed: Speed,
    },
}

/// The walking speed of a [`Target::NoTarget`] step until its owner writes the current one in.
pub const DEFAULT_WALKING_SPEED: Speed = Speed::from_centi_kmh(300);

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
            route: None,
        }
    }

    /// A step over the whole of `route`, at the speed the runner sets.
    #[must_use]
    pub fn on_route(route: Route) -> Self {
        let end = StepEnd::Distance(route.length());
        Self {
            route: Some(Arc::new(route)),
            ..Self::new(StepKind::Work, end, Target::Keep)
        }
    }

    /// The incline the step asks for `metres` after its start: its own, else its route's there.
    #[must_use]
    pub fn incline_at(&self, metres: u32) -> Option<Incline> {
        self.incline
            .or_else(|| self.route.as_ref()?.incline_at(metres))
    }

    /// The step's route has hills and the step follows them.
    #[must_use]
    pub fn follows_hills(&self) -> bool {
        self.incline.is_none() && self.route.as_ref().is_some_and(|r| r.has_heights())
    }

    /// The step as steps of one incline each, for what cannot carry a route: one per slope up
    /// to the step's distance, the note on the first. Just the step without its route if it
    /// does not follow hills or does not end by distance.
    #[must_use]
    pub fn by_slopes(&self) -> Vec<Self> {
        let plain = Self {
            route: None,
            incline: self.incline_at(0),
            ..self.clone()
        };
        let (Some(route), StepEnd::Distance(length), true) =
            (&self.route, self.end, self.follows_hills())
        else {
            return vec![plain];
        };
        let slopes: Vec<_> = route
            .slopes()
            .iter()
            .filter(|s| s.from < length.metres())
            .collect();
        let ends = slopes
            .iter()
            .skip(1)
            .map(|s| s.from)
            .chain([length.metres()]);
        slopes
            .iter()
            .zip(ends)
            .map(|(slope, end)| Self {
                end: StepEnd::Distance(Distance::from_metres(end - slope.from)),
                incline: Some(slope.incline),
                note: self.note.clone().filter(|_| slope.from == 0),
                ..plain.clone()
            })
            .collect()
    }

    /// The steepest climb and the steepest descent the step asks for, 0 where there is none.
    #[must_use]
    pub fn incline_range(&self) -> (Incline, Incline) {
        match (self.incline, &self.route) {
            (Some(incline), _) => (incline.max(Incline::ZERO), incline.min(Incline::ZERO)),
            (None, Some(route)) => route.incline_range(),
            (None, None) => (Incline::ZERO, Incline::ZERO),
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
    /// Index into [`Workout::blocks`] of the [`OuterRepeat`] the row is in, `None` at the top
    /// level.
    pub outer: Option<usize>,
    /// Index into [`Workout::blocks`], or into [`OuterRepeat::blocks`] when `outer` is set.
    pub block: usize,
    /// Index into [`Repeat::steps`] when the block is a repeat group, `None` for a single step.
    pub step: Option<usize>,
}

impl StepRef {
    /// A top-level block: a single step or the header of a group.
    #[must_use]
    pub const fn top(block: usize) -> Self {
        Self {
            outer: None,
            block,
            step: None,
        }
    }

    /// A step of a top-level repeat group.
    #[must_use]
    pub const fn inner(block: usize, step: usize) -> Self {
        Self {
            outer: None,
            block,
            step: Some(step),
        }
    }

    /// The same place inside the outer group at `outer` of [`Workout::blocks`].
    #[must_use]
    pub const fn within(mut self, outer: usize) -> Self {
        self.outer = Some(outer);
        self
    }
}

/// Why a workout cannot be saved or started from the builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkoutError {
    /// The workout has no blocks.
    Empty,
    /// A group has nothing inside. The reference names its header.
    EmptyRepeat(StepRef),
    /// An outer group inside an outer group. The reference names the inner one's header.
    TooDeep(StepRef),
    /// A step ends after zero time or zero distance.
    ZeroLengthStep(StepRef),
    /// A step targets a pace of 0 s/km, which has no belt speed.
    ZeroPace(StepRef),
}

impl fmt::Display for WorkoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("workout has no steps"),
            Self::EmptyRepeat(at) => write!(f, "repeat group {at} has no steps"),
            Self::TooDeep(at) => write!(f, "repeat group {at} is nested too deep"),
            Self::ZeroLengthStep(at) => write!(f, "step {at} has zero length"),
            Self::ZeroPace(at) => write!(f, "step {at} targets a pace of zero"),
        }
    }
}

impl fmt::Display for StepRef {
    /// Formats as `2` for a single step or `1.3` for step 3 of repeat group 1 (zero-based);
    /// inside an outer group the group's index comes first: `0/2`, `0/1.3`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(outer) = self.outer {
            write!(f, "{outer}/")?;
        }
        match self.step {
            Some(step) => write!(f, "{}.{step}", self.block),
            None => write!(f, "{}", self.block),
        }
    }
}

impl std::error::Error for WorkoutError {}

impl Workout {
    /// Checks what the builder must refuse: no steps, an empty group, an outer group inside an
    /// outer group, a zero-length step, a zero pace. Reports the first problem in workout order.
    ///
    /// # Errors
    ///
    /// The first [`WorkoutError`] found.
    pub fn validate(&self) -> Result<(), WorkoutError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)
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
        block_problems(&self.blocks, None, &mut problems);
        problems
    }

    /// Every step of the workout, each once, in workout order.
    #[must_use]
    pub fn steps(&self) -> Vec<&Step> {
        self.blocks.iter().flat_map(Block::steps).collect()
    }

    /// Every step of the workout, each once, in workout order, to change.
    pub fn steps_mut(&mut self) -> Vec<&mut Step> {
        self.blocks.iter_mut().flat_map(Block::steps_mut).collect()
    }
}

/// The problems of `blocks`: the top level (`outer` unset) or the inside of an outer group.
fn block_problems(blocks: &[Block], outer: Option<usize>, out: &mut Vec<WorkoutError>) {
    for (block, entry) in blocks.iter().enumerate() {
        let at = StepRef {
            outer,
            block,
            step: None,
        };
        match entry {
            Block::Step(step) => step_problems(step, at, out),
            Block::Repeat(repeat) => {
                if repeat.steps.is_empty() {
                    out.push(WorkoutError::EmptyRepeat(at));
                }
                for (index, step) in repeat.steps.iter().enumerate() {
                    let at = StepRef {
                        step: Some(index),
                        ..at
                    };
                    step_problems(step, at, out);
                }
            }
            Block::Outer(_) if outer.is_some() => out.push(WorkoutError::TooDeep(at)),
            Block::Outer(group) => {
                if group.blocks.is_empty() {
                    out.push(WorkoutError::EmptyRepeat(at));
                }
                block_problems(&group.blocks, Some(block), out);
            }
        }
    }
}

fn step_problems(step: &Step, at: StepRef, out: &mut Vec<WorkoutError>) {
    if step.end.is_zero() {
        out.push(WorkoutError::ZeroLengthStep(at));
    }
    if step.target == Target::Pace(Pace::from_secs_per_km(0)) {
        out.push(WorkoutError::ZeroPace(at));
    }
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
        assert_eq!(
            w.validate(),
            Err(WorkoutError::EmptyRepeat(StepRef::top(1)))
        );
    }

    #[test]
    fn zero_time_step_is_rejected() {
        let w = workout(vec![Block::Step(step(StepEnd::Time(Duration::ZERO)))]);
        let at = StepRef::top(0);
        assert_eq!(w.validate(), Err(WorkoutError::ZeroLengthStep(at)));
    }

    #[test]
    fn zero_distance_step_in_a_repeat_is_rejected() {
        let ok = step(StepEnd::Time(Duration::from_secs(1)));
        let w = workout(vec![repeat(vec![
            ok,
            step(StepEnd::Distance(Distance::ZERO)),
        ])]);
        let at = StepRef::inner(0, 1);
        assert_eq!(w.validate(), Err(WorkoutError::ZeroLengthStep(at)));
        assert_eq!(at.to_string(), "0.1");
    }

    #[test]
    fn zero_pace_is_rejected() {
        let mut s = step(StepEnd::Open);
        s.target = Target::Pace(Pace::from_secs_per_km(0));
        let w = workout(vec![Block::Step(s)]);
        let at = StepRef::top(0);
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
                WorkoutError::ZeroLengthStep(StepRef::top(0)),
                WorkoutError::EmptyRepeat(StepRef::top(1)),
                WorkoutError::ZeroLengthStep(StepRef::inner(2, 1)),
                WorkoutError::ZeroPace(StepRef::top(3)),
            ]
        );
        assert_eq!(w.validate(), Err(problems[0]));
    }

    #[test]
    fn problems_gives_both_problems_of_one_step() {
        let mut s = step(StepEnd::Distance(Distance::ZERO));
        s.target = Target::Pace(Pace::from_secs_per_km(0));
        let at = StepRef::top(0);
        assert_eq!(
            workout(vec![Block::Step(s)]).problems(),
            [WorkoutError::ZeroLengthStep(at), WorkoutError::ZeroPace(at)]
        );
    }

    fn outer(blocks: Vec<Block>) -> Block {
        Block::Outer(OuterRepeat {
            count: NonZeroU16::MIN,
            blocks,
            skip_last_recovery: true,
        })
    }

    #[test]
    fn problems_inside_an_outer_group_name_the_group() {
        let w = workout(vec![
            Block::Step(step(StepEnd::Open)),
            outer(vec![
                repeat(vec![]),
                repeat(vec![step(StepEnd::Time(Duration::ZERO))]),
                Block::Step(step(StepEnd::Distance(Distance::ZERO))),
            ]),
            outer(vec![]),
        ]);
        assert_eq!(
            w.problems(),
            [
                WorkoutError::EmptyRepeat(StepRef::top(0).within(1)),
                WorkoutError::ZeroLengthStep(StepRef::inner(1, 0).within(1)),
                WorkoutError::ZeroLengthStep(StepRef::top(2).within(1)),
                WorkoutError::EmptyRepeat(StepRef::top(2)),
            ]
        );
        assert_eq!(StepRef::inner(1, 0).within(1).to_string(), "1/1.0");
    }

    #[test]
    fn an_outer_group_in_an_outer_group_is_too_deep() {
        let w = workout(vec![outer(vec![outer(vec![Block::Step(step(
            StepEnd::Open,
        ))])])]);
        assert_eq!(
            w.validate(),
            Err(WorkoutError::TooDeep(StepRef::top(0).within(0)))
        );
    }

    #[test]
    fn steps_lists_every_step_once_in_order() {
        let a = step(StepEnd::Time(Duration::from_secs(1)));
        let b = step(StepEnd::Time(Duration::from_secs(2)));
        let c = step(StepEnd::Time(Duration::from_secs(3)));
        let mut w = workout(vec![
            Block::Step(a.clone()),
            outer(vec![repeat(vec![b.clone()]), Block::Step(c.clone())]),
        ]);
        assert_eq!(w.steps(), [&a, &b, &c]);
        assert_eq!(w.steps_mut().len(), 3);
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
