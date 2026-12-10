//! The step list a run follows: a [`Workout`] copied at start, with repeat groups expanded and
//! *skip last recovery* applied.
//!
//! The expansion is lazy: a [`Plan`] keeps each repeat group once with its round count and walks
//! it with a cursor, instead of allocating `count × steps` entries. A repeat count of
//! [`u16::MAX`] therefore costs no more memory than a count of one, and "one more rep" is a
//! counter increment. Step totals and planned time are computed arithmetically.

use std::time::Duration;

use super::model::{Block, Step, StepEnd, StepKind, Workout};

/// One block of the plan: a single step is a group of one round that is not a repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlanBlock {
    steps: Vec<Step>,
    rounds: u32,
    skip_last_recovery: bool,
    is_repeat: bool,
}

impl PlanBlock {
    /// Whether the last round drops its trailing recovery step.
    fn drops_last_step(&self) -> bool {
        self.skip_last_recovery
            && self
                .steps
                .last()
                .is_some_and(|s| s.kind == StepKind::Recover)
    }

    /// Number of steps run in `round` (zero-based).
    fn round_len(&self, round: u32) -> usize {
        let len = self.steps.len();
        if round.saturating_add(1) == self.rounds && self.drops_last_step() {
            len.saturating_sub(1)
        } else {
            len
        }
    }

    /// Number of steps this block runs in total.
    fn total_steps(&self) -> u64 {
        let per_round = u64::try_from(self.steps.len()).unwrap_or(u64::MAX);
        let all = per_round.saturating_mul(u64::from(self.rounds));
        all.saturating_sub(u64::from(self.drops_last_step() && self.rounds > 0))
    }

    /// Planned time of the steps from (`round`, `step`) to the end of the block. Distance and open
    /// steps count as zero.
    fn time_from(&self, round: u32, step: usize) -> Duration {
        if round >= self.rounds {
            return Duration::ZERO;
        }
        let partial = time_of(self.steps.get(step..self.round_len(round)).unwrap_or(&[]));
        let later_rounds = self.rounds - round - 1;
        if later_rounds == 0 {
            return partial;
        }
        let full = time_of(&self.steps)
            .checked_mul(later_rounds)
            .unwrap_or(Duration::MAX);
        let dropped = if self.drops_last_step() {
            self.steps.last().map_or(Duration::ZERO, step_time)
        } else {
            Duration::ZERO
        };
        partial.saturating_add(full.saturating_sub(dropped))
    }
}

fn step_time(step: &Step) -> Duration {
    match step.end {
        StepEnd::Time(time) => time,
        StepEnd::Distance(_) | StepEnd::Open => Duration::ZERO,
    }
}

fn time_of(steps: &[Step]) -> Duration {
    steps
        .iter()
        .map(step_time)
        .fold(Duration::ZERO, Duration::saturating_add)
}

/// Position of a step in a [`Plan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cursor {
    block: usize,
    round: u32,
    step: usize,
    index: u64,
}

impl Cursor {
    /// Zero-based position of the step in the expanded step list.
    #[must_use]
    pub const fn index(self) -> u64 {
        self.index
    }
}

/// Which round of a repeat group a step belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RepeatPosition {
    /// Index into [`Workout::blocks`] of the repeat group.
    pub block: usize,
    /// Current round, one-based.
    pub round: u32,
    /// Number of rounds, including reps added during the run.
    pub rounds: u32,
}

/// One entry of the expanded step list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedStep<'a> {
    /// Where the step is.
    pub cursor: Cursor,
    /// The step.
    pub step: &'a Step,
    /// Its round, when it is part of a repeat group.
    pub repeat: Option<RepeatPosition>,
}

/// The expanded step list of a workout. See the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    blocks: Vec<PlanBlock>,
}

impl Plan {
    /// Copies `workout` into a plan. Later edits to the workout do not affect it.
    #[must_use]
    pub fn new(workout: &Workout) -> Self {
        let blocks = workout
            .blocks
            .iter()
            .map(|block| match block {
                Block::Step(step) => PlanBlock {
                    steps: vec![step.clone()],
                    rounds: 1,
                    skip_last_recovery: false,
                    is_repeat: false,
                },
                Block::Repeat(repeat) => PlanBlock {
                    steps: repeat.steps.clone(),
                    rounds: u32::from(repeat.count.get()),
                    skip_last_recovery: repeat.skip_last_recovery,
                    is_repeat: true,
                },
            })
            .collect();
        Self { blocks }
    }

    /// The first step, `None` when the plan has no steps.
    #[must_use]
    pub fn first(&self) -> Option<Cursor> {
        self.settle(0, 0, 0, 0)
    }

    /// The step after `cursor`, `None` after the last one.
    #[must_use]
    pub fn next(&self, cursor: Cursor) -> Option<Cursor> {
        self.settle(
            cursor.block,
            cursor.round,
            cursor.step.saturating_add(1),
            cursor.index.saturating_add(1),
        )
    }

    /// Moves a raw position forward to the next step that exists. Each block is passed in at most
    /// two iterations (only the last round can be shorter), so this is bounded by the block count.
    fn settle(
        &self,
        mut block: usize,
        mut round: u32,
        mut step: usize,
        index: u64,
    ) -> Option<Cursor> {
        loop {
            let entry = self.blocks.get(block)?;
            if round < entry.rounds && step < entry.round_len(round) {
                return Some(Cursor {
                    block,
                    round,
                    step,
                    index,
                });
            }
            if round.saturating_add(1) < entry.rounds && !entry.steps.is_empty() {
                round += 1;
            } else {
                block = block.saturating_add(1);
                round = 0;
            }
            step = 0;
        }
    }

    /// The step at `cursor`.
    #[must_use]
    pub fn step(&self, cursor: Cursor) -> Option<&Step> {
        self.blocks.get(cursor.block)?.steps.get(cursor.step)
    }

    /// The repeat round of the step at `cursor`, `None` outside repeat groups.
    #[must_use]
    pub fn repeat_position(&self, cursor: Cursor) -> Option<RepeatPosition> {
        let entry = self.blocks.get(cursor.block)?;
        entry.is_repeat.then_some(RepeatPosition {
            block: cursor.block,
            round: cursor.round.saturating_add(1),
            rounds: entry.rounds,
        })
    }

    /// Adds one round to the repeat group holding `cursor`. Returns `false` when the step is not in
    /// a repeat group or the round count is at [`u32::MAX`].
    pub fn add_round(&mut self, cursor: Cursor) -> bool {
        match self.blocks.get_mut(cursor.block) {
            Some(entry) if entry.is_repeat => match entry.rounds.checked_add(1) {
                Some(rounds) => {
                    entry.rounds = rounds;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// Number of steps in the expanded list.
    #[must_use]
    pub fn total_steps(&self) -> u64 {
        self.blocks
            .iter()
            .map(PlanBlock::total_steps)
            .fold(0, u64::saturating_add)
    }

    /// Sum of all time-based steps. Distance and open steps count as zero.
    #[must_use]
    pub fn planned_time(&self) -> Duration {
        self.blocks
            .iter()
            .map(|b| b.time_from(0, 0))
            .fold(Duration::ZERO, Duration::saturating_add)
    }

    /// Sum of the time-based steps after `cursor`.
    #[must_use]
    pub fn planned_time_after(&self, cursor: Cursor) -> Duration {
        let rest_of_block = self.blocks.get(cursor.block).map_or(Duration::ZERO, |b| {
            b.time_from(cursor.round, cursor.step.saturating_add(1))
        });
        self.blocks
            .iter()
            .skip(cursor.block.saturating_add(1))
            .map(|b| b.time_from(0, 0))
            .fold(rest_of_block, Duration::saturating_add)
    }

    /// The expanded step list, produced lazily. Use `take` for long repeat groups.
    pub fn steps(&self) -> impl Iterator<Item = PlannedStep<'_>> {
        std::iter::successors(self.first(), |c| self.next(*c)).filter_map(|cursor| {
            Some(PlannedStep {
                cursor,
                step: self.step(cursor)?,
                repeat: self.repeat_position(cursor),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use super::*;
    use crate::workout::model::{Repeat, Target, WorkoutId};

    fn timed(kind: StepKind, secs: u64) -> Step {
        Step::new(kind, StepEnd::Time(Duration::from_secs(secs)), Target::Keep)
    }

    fn repeat(count: u16, steps: Vec<Step>, skip: bool) -> Block {
        Block::Repeat(Repeat {
            count: NonZeroU16::new(count).unwrap_or(NonZeroU16::MIN),
            steps,
            skip_last_recovery: skip,
        })
    }

    fn plan(blocks: Vec<Block>) -> Plan {
        Plan::new(&Workout {
            id: WorkoutId::from_u128(0),
            name: String::new(),
            blocks,
        })
    }

    fn intervals(count: u16, skip: bool) -> Plan {
        plan(vec![
            Block::Step(timed(StepKind::Warmup, 900)),
            repeat(
                count,
                vec![timed(StepKind::Work, 40), timed(StepKind::Recover, 180)],
                skip,
            ),
            Block::Step(timed(StepKind::Cooldown, 600)),
        ])
    }

    fn kinds(p: &Plan) -> Vec<StepKind> {
        p.steps().map(|s| s.step.kind).collect()
    }

    #[test]
    fn skip_last_recovery_drops_one_step_and_its_time() {
        let p = intervals(10, true);
        assert_eq!(p.total_steps(), 21);
        assert_eq!(p.steps().count(), 21);
        assert_eq!(p.planned_time(), Duration::from_secs(58 * 60 + 40));
    }

    #[test]
    fn without_skip_every_recovery_runs() {
        let p = intervals(10, false);
        assert_eq!(p.total_steps(), 22);
        assert_eq!(p.planned_time(), Duration::from_secs(61 * 60 + 40));
    }

    #[test]
    fn repeat_count_one_with_skip_runs_only_the_work() {
        let p = intervals(1, true);
        use StepKind::{Cooldown, Warmup, Work};
        assert_eq!(kinds(&p), vec![Warmup, Work, Cooldown]);
        assert_eq!(p.planned_time(), Duration::from_secs(1540));
    }

    #[test]
    fn repeat_count_max_is_counted_without_expanding() {
        let p = intervals(u16::MAX, true);
        assert_eq!(p.total_steps(), 2 * u64::from(u16::MAX) - 1 + 2);
        let secs = 900 + 600 + 220 * u64::from(u16::MAX) - 180;
        assert_eq!(p.planned_time(), Duration::from_secs(secs));
        // The iterator is lazy: taking a few steps does not walk the whole group.
        assert_eq!(p.steps().take(3).count(), 3);
    }

    #[test]
    fn recovery_only_group_with_skip_ends_one_round_early() {
        let p = plan(vec![repeat(3, vec![timed(StepKind::Recover, 10)], true)]);
        assert_eq!(p.total_steps(), 2);
        assert_eq!(p.steps().count(), 2);
    }

    #[test]
    fn empty_repeat_group_is_passed_over() {
        let p = plan(vec![
            repeat(u16::MAX, vec![], true),
            Block::Step(timed(StepKind::Work, 1)),
        ]);
        assert_eq!(p.total_steps(), 1);
        assert_eq!(p.steps().count(), 1);
    }

    #[test]
    fn empty_workout_has_no_first_step() {
        assert_eq!(plan(vec![]).first(), None);
    }

    #[test]
    fn indices_are_consecutive() {
        let p = intervals(3, true);
        let idx: Vec<u64> = p.steps().map(|s| s.cursor.index()).collect();
        assert_eq!(idx, (0..7).collect::<Vec<_>>());
    }

    #[test]
    fn planned_time_after_counts_the_remaining_rounds() {
        let p = intervals(10, true);
        let second = p.steps().nth(1).map(|s| s.cursor);
        // After rep 1: recover 1, then 9 rounds minus the dropped recovery, then the cool-down.
        let expect = 180 + 9 * 220 - 180 + 600;
        assert_eq!(
            second.map(|c| p.planned_time_after(c)),
            Some(Duration::from_secs(expect))
        );
    }

    #[test]
    fn add_round_brings_back_the_dropped_recovery() {
        let mut p = intervals(1, true);
        let work = p.steps().nth(1).map(|s| s.cursor);
        assert_eq!(work.map(|c| p.add_round(c)), Some(true));
        use StepKind::{Cooldown, Recover, Warmup, Work};
        assert_eq!(kinds(&p), vec![Warmup, Work, Recover, Work, Cooldown]);
    }

    #[test]
    fn add_round_outside_a_repeat_is_refused() {
        let mut p = intervals(1, true);
        let first = p.first();
        assert_eq!(first.map(|c| p.add_round(c)), Some(false));
    }

    #[test]
    fn repeat_position_is_one_based() {
        let p = intervals(2, true);
        let pos: Vec<_> = p
            .steps()
            .map(|s| s.repeat.map(|r| (r.round, r.rounds)))
            .collect();
        assert_eq!(
            pos,
            vec![None, Some((1, 2)), Some((1, 2)), Some((2, 2)), None]
        );
    }
}
