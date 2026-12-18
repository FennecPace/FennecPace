//! The step list a run follows: a [`Workout`] copied at start, with repeat groups expanded and
//! *skip last recovery* applied.
//!
//! The expansion is lazy: a [`Plan`] keeps each group once with its round count and walks it
//! with a cursor, instead of allocating `count × steps` entries. An outer group (steps and
//! repeat groups run several times) is walked the same way, one level up. A repeat count of
//! [`u16::MAX`] therefore costs no more memory than a count of one, and "one more rep" is a
//! counter increment. Step totals and planned time are computed arithmetically.

use std::time::Duration;

use super::model::{Block, Step, StepEnd, StepKind, Workout};

/// A run of steps inside a plan block: a single step (one round, not a repeat) or a repeat
/// group.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    steps: Vec<Step>,
    /// Rounds as planned; rounds added during the run are kept by the block ([`Added`]).
    rounds: u32,
    skip_last_recovery: bool,
    is_repeat: bool,
}

impl Member {
    fn single(step: &Step) -> Self {
        Self {
            steps: vec![step.clone()],
            rounds: 1,
            skip_last_recovery: false,
            is_repeat: false,
        }
    }

    /// Whether the last round drops its trailing recovery step.
    fn drops_last_step(&self) -> bool {
        self.skip_last_recovery
            && self
                .steps
                .last()
                .is_some_and(|s| s.kind == StepKind::Recover)
    }

    /// Number of steps run in `round` (zero-based) of `rounds`.
    fn round_len(&self, round: u32, rounds: u32) -> usize {
        let len = self.steps.len();
        if round.saturating_add(1) == rounds && self.drops_last_step() {
            len.saturating_sub(1)
        } else {
            len
        }
    }

    /// Number of steps `rounds` rounds run in total.
    fn total_steps(&self, rounds: u32) -> u64 {
        let per_round = u64::try_from(self.steps.len()).unwrap_or(u64::MAX);
        let all = per_round.saturating_mul(u64::from(rounds));
        all.saturating_sub(u64::from(self.drops_last_step() && rounds > 0))
    }

    /// Planned time of the steps from (`round`, `step`) to the end of `rounds` rounds. Distance
    /// and open steps count as zero.
    fn time_from(&self, round: u32, step: usize, rounds: u32) -> Duration {
        if round >= rounds {
            return Duration::ZERO;
        }
        let partial = time_of(
            self.steps
                .get(step..self.round_len(round, rounds))
                .unwrap_or(&[]),
        );
        let later_rounds = rounds - round - 1;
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

/// Rounds added during the run to one repeat group, in one round of its block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Added {
    round: u32,
    member: usize,
    rounds: u32,
}

/// One block of the plan: its members run `rounds` times. A single step and a repeat group are
/// blocks of one round with one member; an outer group has a member per step or repeat group
/// inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlanBlock {
    members: Vec<Member>,
    rounds: u32,
    skip_last_recovery: bool,
    is_outer: bool,
    added: Vec<Added>,
}

impl PlanBlock {
    fn of_one(member: Member) -> Self {
        Self {
            members: vec![member],
            rounds: 1,
            skip_last_recovery: false,
            is_outer: false,
            added: Vec::new(),
        }
    }

    /// Whether the last round drops its trailing member: a single recovery step.
    fn drops_last_member(&self) -> bool {
        self.skip_last_recovery
            && self.members.last().is_some_and(|m| {
                !m.is_repeat && m.steps.first().is_some_and(|s| s.kind == StepKind::Recover)
            })
    }

    /// Number of members run in `round` (zero-based).
    fn members_in(&self, round: u32) -> usize {
        let len = self.members.len();
        if round.saturating_add(1) == self.rounds && self.drops_last_member() {
            len.saturating_sub(1)
        } else {
            len
        }
    }

    /// Rounds of `member` in `round` of the block, with the ones added during the run.
    fn member_rounds(&self, round: u32, member: usize) -> u32 {
        let base = self.members.get(member).map_or(0, |m| m.rounds);
        self.added
            .iter()
            .filter(|a| a.round == round && a.member == member)
            .fold(base, |sum, a| sum.saturating_add(a.rounds))
    }

    /// Whether no member holds a step.
    fn is_hollow(&self) -> bool {
        self.members.iter().all(|m| m.steps.is_empty())
    }

    /// Number of steps this block runs in total.
    fn total_steps(&self) -> u64 {
        if self.rounds == 0 {
            return 0;
        }
        let per_round = self
            .members
            .iter()
            .map(|m| m.total_steps(m.rounds))
            .fold(0, u64::saturating_add);
        let dropped = match self.members.last() {
            Some(last) if self.drops_last_member() => last.total_steps(last.rounds),
            _ => 0,
        };
        let added = self
            .added
            .iter()
            .filter_map(|a| {
                let len = u64::try_from(self.members.get(a.member)?.steps.len()).ok()?;
                Some(len.saturating_mul(u64::from(a.rounds)))
            })
            .fold(0, u64::saturating_add);
        per_round
            .saturating_mul(u64::from(self.rounds))
            .saturating_sub(dropped)
            .saturating_add(added)
    }

    /// Planned time of the steps from (`round`, `member`, `lap`, `step`) to the end of the
    /// block. Distance and open steps count as zero.
    fn time_from(&self, round: u32, member: usize, lap: u32, step: usize) -> Duration {
        if round >= self.rounds {
            return Duration::ZERO;
        }
        let mut time = self.members.get(member).map_or(Duration::ZERO, |m| {
            m.time_from(lap, step, self.member_rounds(round, member))
        });
        for (later, m) in self
            .members
            .iter()
            .enumerate()
            .take(self.members_in(round))
            .skip(member.saturating_add(1))
        {
            time = time.saturating_add(m.time_from(0, 0, self.member_rounds(round, later)));
        }
        let later_rounds = self.rounds - round - 1;
        if later_rounds == 0 {
            return time;
        }
        let per_round = self
            .members
            .iter()
            .map(|m| m.time_from(0, 0, m.rounds))
            .fold(Duration::ZERO, Duration::saturating_add);
        let dropped = match self.members.last() {
            Some(last) if self.drops_last_member() => last.time_from(0, 0, last.rounds),
            _ => Duration::ZERO,
        };
        let added = self
            .added
            .iter()
            .filter(|a| a.round > round)
            .filter_map(|a| {
                let m = self.members.get(a.member)?;
                Some(
                    time_of(&m.steps)
                        .checked_mul(a.rounds)
                        .unwrap_or(Duration::MAX),
                )
            })
            .fold(Duration::ZERO, Duration::saturating_add);
        time.saturating_add(
            per_round
                .checked_mul(later_rounds)
                .unwrap_or(Duration::MAX)
                .saturating_sub(dropped),
        )
        .saturating_add(added)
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
    /// Round of the block (an outer group's round; 0 elsewhere).
    round: u32,
    member: usize,
    /// Round of the member (a repeat group's round; 0 for a single step).
    lap: u32,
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

/// A round of a group: which one, of how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Round {
    /// Current round, one-based.
    pub round: u32,
    /// Number of rounds, including rounds added during the run.
    pub rounds: u32,
}

/// Which round of its group a step belongs to: the innermost group holding the step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RepeatPosition {
    /// Index into [`Workout::blocks`] of the group, or of the outer group around it.
    pub block: usize,
    /// Index into [`OuterRepeat::blocks`](super::model::OuterRepeat::blocks) of the repeat
    /// group, when it sits in an outer group.
    pub member: Option<usize>,
    /// Current round, one-based.
    pub round: u32,
    /// Number of rounds, including reps added during the run.
    pub rounds: u32,
    /// The round of the outer group around the repeat group, when there is one.
    pub outer: Option<Round>,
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

fn repeat_member(repeat: &super::model::Repeat) -> Member {
    Member {
        steps: repeat.steps.clone(),
        rounds: u32::from(repeat.count.get()),
        skip_last_recovery: repeat.skip_last_recovery,
        is_repeat: true,
    }
}

impl Plan {
    /// Copies `workout` into a plan. Later edits to the workout do not affect it.
    #[must_use]
    pub fn new(workout: &Workout) -> Self {
        let blocks = workout
            .blocks
            .iter()
            .map(|block| match block {
                Block::Step(step) => PlanBlock::of_one(Member::single(step)),
                Block::Repeat(repeat) => PlanBlock::of_one(repeat_member(repeat)),
                Block::Outer(outer) => PlanBlock {
                    members: outer
                        .blocks
                        .iter()
                        .filter_map(|inner| match inner {
                            Block::Step(step) => Some(Member::single(step)),
                            Block::Repeat(repeat) => Some(repeat_member(repeat)),
                            // Too deep: validation refuses it, the plan passes over it.
                            Block::Outer(_) => None,
                        })
                        .collect(),
                    rounds: u32::from(outer.count.get()),
                    skip_last_recovery: outer.skip_last_recovery,
                    is_outer: true,
                    added: Vec::new(),
                },
            })
            .collect();
        Self { blocks }
    }

    /// The first step, `None` when the plan has no steps.
    #[must_use]
    pub fn first(&self) -> Option<Cursor> {
        self.settle(Cursor {
            block: 0,
            round: 0,
            member: 0,
            lap: 0,
            step: 0,
            index: 0,
        })
    }

    /// The step after `cursor`, `None` after the last one.
    #[must_use]
    pub fn next(&self, cursor: Cursor) -> Option<Cursor> {
        self.settle(Cursor {
            step: cursor.step.saturating_add(1),
            index: cursor.index.saturating_add(1),
            ..cursor
        })
    }

    /// Moves a raw position forward to the next step that exists. A member is passed in at most
    /// two iterations (only its last round can be shorter) and a block without steps at once, so
    /// this is bounded by the members of the plan, times the rounds of an outer group that
    /// holds nothing but recoveries it drops.
    fn settle(&self, mut at: Cursor) -> Option<Cursor> {
        loop {
            let entry = self.blocks.get(at.block)?;
            if at.round < entry.rounds
                && at.member < entry.members_in(at.round)
                && let Some(member) = entry.members.get(at.member)
            {
                let laps = entry.member_rounds(at.round, at.member);
                if at.lap < laps && at.step < member.round_len(at.lap, laps) {
                    return Some(at);
                }
                if at.lap.saturating_add(1) < laps && !member.steps.is_empty() {
                    at.lap += 1;
                } else {
                    at.member += 1;
                    at.lap = 0;
                }
                at.step = 0;
                continue;
            }
            if at.round.saturating_add(1) < entry.rounds && !entry.is_hollow() {
                at.round += 1;
            } else {
                at.block = at.block.saturating_add(1);
                at.round = 0;
            }
            at.member = 0;
            at.lap = 0;
            at.step = 0;
        }
    }

    /// The step at `cursor`.
    #[must_use]
    pub fn step(&self, cursor: Cursor) -> Option<&Step> {
        self.blocks
            .get(cursor.block)?
            .members
            .get(cursor.member)?
            .steps
            .get(cursor.step)
    }

    /// The round of the step at `cursor` in the innermost group holding it, `None` outside
    /// groups.
    #[must_use]
    pub fn repeat_position(&self, cursor: Cursor) -> Option<RepeatPosition> {
        let entry = self.blocks.get(cursor.block)?;
        let member = entry.members.get(cursor.member)?;
        let round = Round {
            round: cursor.round.saturating_add(1),
            rounds: entry.rounds,
        };
        if member.is_repeat {
            Some(RepeatPosition {
                block: cursor.block,
                member: entry.is_outer.then_some(cursor.member),
                round: cursor.lap.saturating_add(1),
                rounds: entry.member_rounds(cursor.round, cursor.member),
                outer: entry.is_outer.then_some(round),
            })
        } else {
            entry.is_outer.then_some(RepeatPosition {
                block: cursor.block,
                member: None,
                round: round.round,
                rounds: round.rounds,
                outer: None,
            })
        }
    }

    /// Adds one round to the innermost group holding `cursor`: to a repeat group for this pass
    /// only (the other rounds of an outer group around it keep their count), to an outer group
    /// when the step sits in it directly. Returns `false` when the step is not in a group or the
    /// round count is at [`u32::MAX`].
    pub fn add_round(&mut self, cursor: Cursor) -> bool {
        let Some(entry) = self.blocks.get_mut(cursor.block) else {
            return false;
        };
        let Some(member) = entry.members.get(cursor.member) else {
            return false;
        };
        if member.is_repeat {
            if entry.member_rounds(cursor.round, cursor.member) == u32::MAX {
                return false;
            }
            match entry
                .added
                .iter_mut()
                .find(|a| a.round == cursor.round && a.member == cursor.member)
            {
                Some(added) => added.rounds = added.rounds.saturating_add(1),
                None => entry.added.push(Added {
                    round: cursor.round,
                    member: cursor.member,
                    rounds: 1,
                }),
            }
            return true;
        }
        if !entry.is_outer {
            return false;
        }
        match entry.rounds.checked_add(1) {
            Some(rounds) => {
                entry.rounds = rounds;
                true
            }
            None => false,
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
            .map(|b| b.time_from(0, 0, 0, 0))
            .fold(Duration::ZERO, Duration::saturating_add)
    }

    /// Sum of the time-based steps after `cursor`.
    #[must_use]
    pub fn planned_time_after(&self, cursor: Cursor) -> Duration {
        let rest_of_block = self.blocks.get(cursor.block).map_or(Duration::ZERO, |b| {
            b.time_from(
                cursor.round,
                cursor.member,
                cursor.lap,
                cursor.step.saturating_add(1),
            )
        });
        self.blocks
            .iter()
            .skip(cursor.block.saturating_add(1))
            .map(|b| b.time_from(0, 0, 0, 0))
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
    use crate::workout::model::{OuterRepeat, Repeat, Target, WorkoutId};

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

    fn outer(count: u16, blocks: Vec<Block>, skip: bool) -> Block {
        Block::Outer(OuterRepeat {
            count: NonZeroU16::new(count).unwrap_or(NonZeroU16::MIN),
            blocks,
            skip_last_recovery: skip,
        })
    }

    /// Warm-up 600, `sets` × (`reps` × (Work 40 + Recover 180) + Recover 300), Cool-down 600.
    fn sets(sets: u16, reps: u16, skip: bool) -> Plan {
        plan(vec![
            Block::Step(timed(StepKind::Warmup, 600)),
            outer(
                sets,
                vec![
                    repeat(
                        reps,
                        vec![timed(StepKind::Work, 40), timed(StepKind::Recover, 180)],
                        skip,
                    ),
                    Block::Step(timed(StepKind::Recover, 300)),
                ],
                skip,
            ),
            Block::Step(timed(StepKind::Cooldown, 600)),
        ])
    }

    fn secs(p: &Plan) -> Vec<u64> {
        p.steps()
            .map(|s| step_time(s.step).as_secs())
            .collect::<Vec<_>>()
    }

    #[test]
    fn outer_group_runs_its_blocks_once_per_round() {
        let p = sets(2, 2, false);
        assert_eq!(
            secs(&p),
            [600, 40, 180, 40, 180, 300, 40, 180, 40, 180, 300, 600]
        );
        assert_eq!(p.total_steps(), 12);
        assert_eq!(p.planned_time(), Duration::from_secs(2680));
    }

    #[test]
    fn outer_group_skips_each_last_recovery_and_its_own_in_the_last_round() {
        let p = sets(2, 2, true);
        // Each pass of the inner group drops its last recovery; the last round drops the rest.
        assert_eq!(secs(&p), [600, 40, 180, 40, 300, 40, 180, 40, 600]);
        assert_eq!(p.total_steps(), 9);
        assert_eq!(p.planned_time(), Duration::from_secs(2020));
        let idx: Vec<u64> = p.steps().map(|s| s.cursor.index()).collect();
        assert_eq!(idx, (0..9).collect::<Vec<_>>());
    }

    #[test]
    fn outer_group_of_one_round_with_skip_runs_only_the_inner_group() {
        let p = sets(1, 1, true);
        assert_eq!(secs(&p), [600, 40, 600]);
        assert_eq!(p.total_steps(), 3);
    }

    #[test]
    fn outer_counts_at_max_are_counted_without_expanding() {
        let p = sets(u16::MAX, u16::MAX, true);
        let n = u64::from(u16::MAX);
        // Per round 2n - 1 steps and the rest; the last round has no rest.
        assert_eq!(p.total_steps(), 2 + n * (2 * n - 1 + 1) - 1);
        let round = 220 * n - 180 + 300;
        assert_eq!(
            p.planned_time(),
            Duration::from_secs(1200 + n * round - 300)
        );
        assert_eq!(p.steps().take(5).count(), 5);
    }

    #[test]
    fn planned_time_after_counts_the_rest_of_the_round_and_the_later_rounds() {
        let p = sets(3, 2, true);
        // Steps: 600 | 40 180 40 300 | 40 180 40 300 | 40 180 40 | 600.
        let total = 600 + 2 * 560 + 260 + 600;
        assert_eq!(p.planned_time(), Duration::from_secs(total));
        let mut left = total;
        for s in p.steps() {
            left -= step_time(s.step).as_secs();
            assert_eq!(
                p.planned_time_after(s.cursor),
                Duration::from_secs(left),
                "after step {}",
                s.cursor.index()
            );
        }
        assert_eq!(left, 0);
    }

    #[test]
    fn positions_in_an_outer_group_name_both_rounds() {
        let p = sets(2, 2, true);
        let pos: Vec<_> = p
            .steps()
            .map(|s| {
                s.repeat
                    .map(|r| (r.round, r.rounds, r.outer.map(|o| (o.round, o.rounds))))
            })
            .collect();
        assert_eq!(
            pos,
            vec![
                None,
                Some((1, 2, Some((1, 2)))),
                Some((1, 2, Some((1, 2)))),
                Some((2, 2, Some((1, 2)))),
                // The rest between the rounds belongs to the outer group alone.
                Some((1, 2, None)),
                Some((1, 2, Some((2, 2)))),
                Some((1, 2, Some((2, 2)))),
                Some((2, 2, Some((2, 2)))),
                None,
            ]
        );
        let members: Vec<_> = p
            .steps()
            .filter_map(|s| s.repeat)
            .map(|r| r.member)
            .collect();
        assert_eq!(members[0], Some(0));
        assert_eq!(members[3], None);
    }

    #[test]
    fn add_round_in_an_inner_group_lengthens_this_pass_only() {
        let mut p = sets(2, 1, true);
        // 600 | 40 300 | 40 | 600
        assert_eq!(secs(&p), [600, 40, 300, 40, 600]);
        let work = p.steps().nth(1).map(|s| s.cursor);
        assert_eq!(work.map(|c| p.add_round(c)), Some(true));
        assert_eq!(secs(&p), [600, 40, 180, 40, 300, 40, 600]);
        assert_eq!(p.total_steps(), 7);
        assert_eq!(p.planned_time(), Duration::from_secs(1800));
        assert_eq!(
            work.and_then(|c| p.repeat_position(c)).map(|r| r.rounds),
            Some(2)
        );
        assert_eq!(
            work.map(|c| p.planned_time_after(c)),
            Some(Duration::from_secs(180 + 40 + 300 + 40 + 600))
        );
        // Twice in the same pass adds up.
        assert_eq!(work.map(|c| p.add_round(c)), Some(true));
        assert_eq!(p.total_steps(), 9);
    }

    #[test]
    fn add_round_on_the_rest_of_an_outer_group_adds_an_outer_round() {
        let mut p = sets(2, 1, true);
        let rest = p.steps().nth(2).map(|s| s.cursor);
        assert_eq!(rest.map(|c| p.add_round(c)), Some(true));
        assert_eq!(secs(&p), [600, 40, 300, 40, 300, 40, 600]);
        assert_eq!(p.total_steps(), 7);
    }

    #[test]
    fn hollow_outer_groups_are_passed_over() {
        let p = plan(vec![
            outer(u16::MAX, vec![], true),
            outer(u16::MAX, vec![repeat(u16::MAX, vec![], true)], true),
            Block::Step(timed(StepKind::Work, 1)),
        ]);
        assert_eq!(p.total_steps(), 1);
        assert_eq!(p.steps().count(), 1);
    }

    #[test]
    fn an_outer_group_in_an_outer_group_is_passed_over() {
        let p = plan(vec![outer(
            2,
            vec![
                Block::Step(timed(StepKind::Work, 5)),
                outer(3, vec![Block::Step(timed(StepKind::Work, 7))], false),
            ],
            false,
        )]);
        assert_eq!(secs(&p), [5, 5]);
        assert_eq!(p.total_steps(), 2);
    }

    #[test]
    fn recovery_only_outer_group_with_skip_ends_one_round_early() {
        let p = plan(vec![outer(
            3,
            vec![Block::Step(timed(StepKind::Recover, 10))],
            true,
        )]);
        assert_eq!(p.total_steps(), 2);
        assert_eq!(p.steps().count(), 2);
    }
}
