//! The workout editor: edits on a workout's blocks and the flattened rows the UI shows.
//!
//! A row is addressed like [`StepRef`]: `block` indexes the blocks, `step` is the step inside a
//! repeat group, `None` for a single step and for a group's header row; `outer` names the outer
//! group the row is in. The UI gets the outer group and the block as one number
//! ([`row_block`], [`row_ref`]).
//!
//! Groups go two levels: an outer group holds steps and repeat groups. "Repeat in repeat" on a
//! top-level repeat group puts it into a new outer group; on an outer group it adds a repeat
//! group to it.
//!
//! Moves: a top-level row (a step or a whole group) swaps with the neighbouring block. A row
//! in a group moves inside it; the first one moving up leaves the group and becomes a block
//! just before it, the last one moving down a block just after it. Removing a header removes
//! the whole group; removing the last row of a group leaves an empty group, which validation
//! reports.

use std::num::NonZeroU16;
use std::time::Duration;

use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::{Incline, Pace, Speed};
use fennecpace_core::workout::model::{
    Block, DEFAULT_WALKING_SPEED, OuterRepeat, Repeat, Step, StepEnd, StepKind, StepRef, Target,
    Workout, WorkoutError,
};
use fennecpace_core::workout::route::Route;
use fennecpace_core::workout::target::TodayOffset;
use fennecpace_core::workout::zones::{ZoneKey, ZoneRef, default_range};

use super::fields;
use super::pace_zones::PaceZones;
use super::types::Units;
use super::view::{self, EditorField, EditorRow, EditorRowKind, TargetMode, int};
use super::workouts::{step_end, step_kind, target_mode, target_speed};

/// Most steps one workout may hold in the editor, each step counted once (steps of a repeat
/// group once, not per round).
pub const MAX_EDITOR_STEPS: usize = 500;

/// Pace a new pace target starts from when there is no speed to convert, s/km.
const DEFAULT_PACE: Pace = Pace::from_secs_per_km(360);
/// Speed a new speed target starts from when there is no pace to convert, 0.01 km/h.
const DEFAULT_SPEED: Speed = Speed::from_centi_kmh(1000);
/// Rounds of a new repeat group.
const NEW_REPEAT_ROUNDS: u16 = 4;
/// Rounds of a new outer group.
const NEW_OUTER_ROUNDS: u16 = 2;
/// Bits of a row's block number that hold the block; the outer group's index plus one sits
/// above them.
const ROW_BLOCK_BITS: u32 = 16;

/// The block number the UI gets for a row: the block's index, and above it the index of the
/// outer group the row is in, plus one. A row past what fits gets -1, which names no row.
#[must_use]
pub fn row_block(at: StepRef) -> i32 {
    let limit = 1usize << ROW_BLOCK_BITS;
    let outer = at.outer.map_or(0, |o| o.saturating_add(1));
    if at.block >= limit || outer >= limit / 2 {
        return -1;
    }
    i32::try_from((outer << ROW_BLOCK_BITS) | at.block).unwrap_or(-1)
}

/// An editor row from the UI's integers ([`row_block`]): `step` -1 is a single step or a
/// header; other negatives are not a row.
#[must_use]
pub fn row_ref(block: i32, step: i32) -> Option<StepRef> {
    let packed = usize::try_from(block).ok()?;
    let step = match step {
        -1 => None,
        step => Some(usize::try_from(step).ok()?),
    };
    Some(StepRef {
        outer: (packed >> ROW_BLOCK_BITS).checked_sub(1),
        block: packed & ((1 << ROW_BLOCK_BITS) - 1),
        step,
    })
}

/// The step a new workout and "Add step" start with: Work, 5:00, keep speed and incline.
#[must_use]
pub const fn default_step() -> Step {
    Step::new(
        StepKind::Work,
        StepEnd::Time(Duration::from_secs(300)),
        Target::Keep,
    )
}

/// A one-minute step that keeps speed and incline.
const fn minute(kind: StepKind) -> Step {
    Step::new(kind, StepEnd::Time(Duration::from_secs(60)), Target::Keep)
}

/// Steps of `blocks`, each counted once.
#[must_use]
pub fn step_count(blocks: &[Block]) -> usize {
    blocks.iter().map(|b| b.steps().len()).sum()
}

/// Room for `more` steps.
fn room(blocks: &[Block], more: usize) -> bool {
    step_count(blocks).saturating_add(more) <= MAX_EDITOR_STEPS
}

/// A step at the end. `false` when the workout is full.
pub fn add_step(blocks: &mut Vec<Block>) -> bool {
    if !room(blocks, 1) {
        return false;
    }
    blocks.push(Block::Step(default_step()));
    true
}

/// 4 × (Work 1:00 + Recover 1:00), skip last recovery on.
fn new_repeat() -> Block {
    Block::Repeat(Repeat {
        count: NonZeroU16::new(NEW_REPEAT_ROUNDS).unwrap_or(NonZeroU16::MIN),
        steps: vec![minute(StepKind::Work), minute(StepKind::Recover)],
        skip_last_recovery: true,
    })
}

/// A repeat group at the end: 4 × (Work 1:00 + Recover 1:00), skip last recovery on.
pub fn add_repeat(blocks: &mut Vec<Block>) -> bool {
    if !room(blocks, 2) {
        return false;
    }
    blocks.push(new_repeat());
    true
}

/// The blocks a row's `block` indexes: the workout's, or those of its outer group.
fn level(blocks: &[Block], outer: Option<usize>) -> Option<&[Block]> {
    match outer {
        None => Some(blocks),
        Some(o) => match blocks.get(o)? {
            Block::Outer(group) => Some(&group.blocks),
            Block::Step(_) | Block::Repeat(_) => None,
        },
    }
}

fn level_mut(blocks: &mut Vec<Block>, outer: Option<usize>) -> Option<&mut Vec<Block>> {
    match outer {
        None => Some(blocks),
        Some(o) => match blocks.get_mut(o)? {
            Block::Outer(group) => Some(&mut group.blocks),
            Block::Step(_) | Block::Repeat(_) => None,
        },
    }
}

/// A step at the end of the group whose header is `at`: Work 1:00 in a repeat group, Recover
/// 1:00 (the rest between the rounds) in an outer group.
pub fn add_step_to_repeat(blocks: &mut Vec<Block>, at: StepRef) -> bool {
    if at.step.is_some() || !room(blocks, 1) {
        return false;
    }
    match level_mut(blocks, at.outer).and_then(|l| l.get_mut(at.block)) {
        Some(Block::Repeat(repeat)) => {
            repeat.steps.push(minute(StepKind::Work));
            true
        }
        Some(Block::Outer(group)) => {
            group.blocks.push(Block::Step(minute(StepKind::Recover)));
            true
        }
        Some(Block::Step(_)) | None => false,
    }
}

/// "Repeat in repeat" on the top-level group whose header is `at`: a repeat group goes into a
/// new outer group of 2 rounds (skip last recovery on), an outer group gets a new repeat group
/// at its end. `false` for any other row, and when the workout is full.
pub fn add_repeat_to_repeat(blocks: &mut [Block], at: StepRef) -> bool {
    if at.outer.is_some() || at.step.is_some() {
        return false;
    }
    let has_room = room(blocks, 2);
    match blocks.get_mut(at.block) {
        Some(Block::Outer(group)) if has_room => {
            group.blocks.push(new_repeat());
            true
        }
        Some(entry @ Block::Repeat(_)) => {
            let inner = std::mem::replace(entry, Block::Step(default_step()));
            *entry = Block::Outer(OuterRepeat {
                count: NonZeroU16::new(NEW_OUTER_ROUNDS).unwrap_or(NonZeroU16::MIN),
                blocks: vec![inner],
                skip_last_recovery: true,
            });
            true
        }
        Some(Block::Step(_) | Block::Outer(_)) | None => false,
    }
}

/// "Split rounds" on the top-level group whose header is `at`: every round becomes blocks of its
/// own, in order, so each round can get its own speed and incline. The run stays the same: the
/// last round goes without its trailing recovery when the group skips it. `false` for any other
/// row, a group of one round, and when the rounds do not fit the workout.
pub fn split_rounds(blocks: &mut Vec<Block>, at: StepRef) -> bool {
    if at.outer.is_some() || at.step.is_some() {
        return false;
    }
    let (round, count, skip) = match blocks.get(at.block) {
        Some(Block::Repeat(r)) => (
            r.steps.iter().cloned().map(Block::Step).collect::<Vec<_>>(),
            usize::from(r.count.get()),
            r.skip_last_recovery,
        ),
        Some(Block::Outer(g)) => (
            g.blocks.clone(),
            usize::from(g.count.get()),
            g.skip_last_recovery,
        ),
        Some(Block::Step(_)) | None => return false,
    };
    let more = step_count(&round).saturating_mul(count - 1);
    if count < 2 || round.is_empty() || !room(blocks, more) {
        return false;
    }
    let mut rounds: Vec<Block> = round
        .iter()
        .cycle()
        .take(round.len() * count)
        .cloned()
        .collect();
    if skip && matches!(rounds.last(), Some(Block::Step(s)) if s.kind == StepKind::Recover) {
        rounds.pop();
    }
    blocks.splice(at.block..=at.block, rounds);
    true
}

/// Steepest suggested incline, 0.1 %.
const MAX_SUGGESTED_INCLINE: i16 = 30;

/// The incline that stands in for the air resistance of running outdoors at `speed`, in steps
/// of 0.5 %. The resistance grows with the square of the speed; the scale is set to 2 % at
/// 18 km/h (chosen, not measured; a common rule of thumb is a flat 1 %). At most 3 %.
#[must_use]
pub fn suggested_incline(speed: Speed) -> Incline {
    let centi = u64::from(speed.centi_kmh());
    // 0.5 % per (9 km/h)^2, to the nearest.
    let halves = (centi * centi + 405_000) / 810_000;
    let deci = i16::try_from(halves.saturating_mul(5)).unwrap_or(i16::MAX);
    Incline::from_deci_percent(deci.min(MAX_SUGGESTED_INCLINE))
}

/// Writes the suggested incline into every step that has a speed of its own, never above
/// `max`. Steps that keep the speed and steps on the hills of a route stay as they are. Returns whether a step changed.
pub fn suggest_inclines(blocks: &mut [Block], max: Incline) -> bool {
    let mut changed = false;
    for step in blocks.iter_mut().flat_map(Block::steps_mut) {
        let speed = target_speed(step.target, TodayOffset::NONE, Speed::from_centi_kmh(1));
        if speed == 0 || step.follows_hills() {
            continue;
        }
        let incline = Some(suggested_incline(Speed::from_centi_kmh(speed)).min(max));
        changed |= step.incline != incline;
        step.incline = incline;
    }
    changed
}

/// Whether `at` names a row: a block, or a step of a repeat group.
fn exists(blocks: &[Block], at: StepRef) -> bool {
    let Some(level) = level(blocks, at.outer) else {
        return false;
    };
    match (level.get(at.block), at.step) {
        (Some(_), None) => true,
        (Some(Block::Repeat(r)), Some(i)) => i < r.steps.len(),
        (Some(Block::Step(_) | Block::Outer(_)) | None, _) => false,
    }
}

/// Removes a row.
pub fn remove(blocks: &mut Vec<Block>, at: StepRef) -> bool {
    if !exists(blocks, at) {
        return false;
    }
    let Some(level) = level_mut(blocks, at.outer) else {
        return false;
    };
    match at.step {
        None => {
            level.remove(at.block);
        }
        Some(i) => {
            if let Some(Block::Repeat(r)) = level.get_mut(at.block) {
                r.steps.remove(i);
            }
        }
    }
    true
}

/// Whether the row can move up (`up`) or down.
#[must_use]
pub fn can_move(blocks: &[Block], at: StepRef, up: bool) -> bool {
    if !exists(blocks, at) {
        return false;
    }
    match (at.step, at.outer) {
        // Rows in a group can always move: at its edge they leave it.
        (Some(_), _) | (None, Some(_)) => true,
        (None, None) if up => at.block > 0,
        (None, None) => at.block + 1 < blocks.len(),
    }
}

/// Moves a row one place: up for a negative `delta`, down for a positive one.
pub fn move_row(blocks: &mut Vec<Block>, at: StepRef, delta: i32) -> bool {
    let up = match delta {
        ..0 => true,
        0 => return false,
        1.. => false,
    };
    if !can_move(blocks, at, up) {
        return false;
    }
    let Some(i) = at.step else {
        return move_block(blocks, at, up);
    };
    let Some(level) = level_mut(blocks, at.outer) else {
        return false;
    };
    let Some(Block::Repeat(repeat)) = level.get_mut(at.block) else {
        return false;
    };
    let last = repeat.steps.len() - 1;
    match (up, i) {
        (true, 0) => {
            let step = repeat.steps.remove(0);
            level.insert(at.block, Block::Step(step));
        }
        (false, i) if i == last => {
            let step = repeat.steps.remove(i);
            level.insert(at.block + 1, Block::Step(step));
        }
        (true, i) => repeat.steps.swap(i, i - 1),
        (false, i) => repeat.steps.swap(i, i + 1),
    }
    true
}

/// Moves a block (a single step or a whole group) one place; at the edge of an outer group it
/// leaves the group.
fn move_block(blocks: &mut Vec<Block>, at: StepRef, up: bool) -> bool {
    let Some(outer) = at.outer else {
        let other = if up { at.block - 1 } else { at.block + 1 };
        blocks.swap(at.block, other);
        return true;
    };
    let Some(level) = level_mut(blocks, at.outer) else {
        return false;
    };
    let last = level.len() - 1;
    match (up, at.block) {
        (true, 0) => {
            let block = level.remove(0);
            blocks.insert(outer, block);
        }
        (false, i) if i == last => {
            let block = level.remove(i);
            blocks.insert(outer + 1, block);
        }
        (true, i) => level.swap(i, i - 1),
        (false, i) => level.swap(i, i + 1),
    }
    true
}

/// The step a row shows, if it shows one.
pub fn step_mut(blocks: &mut Vec<Block>, at: StepRef) -> Option<&mut Step> {
    match (level_mut(blocks, at.outer)?.get_mut(at.block)?, at.step) {
        (Block::Step(step), None) => Some(step),
        (Block::Repeat(r), Some(i)) => r.steps.get_mut(i),
        (Block::Step(_) | Block::Outer(_), Some(_))
        | (Block::Repeat(_) | Block::Outer(_), None) => None,
    }
}

/// What a group's header row sets: its round count and *skip last recovery*.
#[derive(Debug)]
pub struct GroupMut<'a> {
    /// Number of rounds.
    pub count: &'a mut NonZeroU16,
    /// Drop the trailing recovery of the last round.
    pub skip_last_recovery: &'a mut bool,
}

/// The group whose header is `at`: a repeat group or an outer group.
pub fn group_mut(blocks: &mut Vec<Block>, at: StepRef) -> Option<GroupMut<'_>> {
    if at.step.is_some() {
        return None;
    }
    match level_mut(blocks, at.outer)?.get_mut(at.block)? {
        Block::Repeat(r) => Some(GroupMut {
            count: &mut r.count,
            skip_last_recovery: &mut r.skip_last_recovery,
        }),
        Block::Outer(g) => Some(GroupMut {
            count: &mut g.count,
            skip_last_recovery: &mut g.skip_last_recovery,
        }),
        Block::Step(_) => None,
    }
}

/// Changes how a step ends: time 5:00 (unless it already ends by time), distance 1 km, open.
pub fn set_end(step: &mut Step, end: view::StepEnd) {
    step.end = match (end, step.end) {
        (view::StepEnd::Time, StepEnd::Time(t)) => StepEnd::Time(t),
        (view::StepEnd::Time, _) => StepEnd::Time(Duration::from_secs(300)),
        (view::StepEnd::Distance, _) => {
            StepEnd::Distance(fennecpace_core::units::Distance::from_metres(1000))
        }
        (view::StepEnd::Open, _) => StepEnd::Open,
    };
}

/// What a zone step shows in place of its zone's name once that zone was deleted. The step
/// keeps the speed the zone last gave it.
pub const ZONE_REMOVED: &str = "Zone removed";

/// A zone's speed on the 0.1 km/h grid the speed field types in, never zero.
fn snap_tenth(speed: Speed) -> Speed {
    let centi = (speed.centi_kmh() + 5) / 10 * 10;
    Speed::from_centi_kmh(centi.max(10))
}

/// Changes how the target is given, converting where it can: a pace from the current speed
/// (else 6:00 /km), a speed from the current pace (else 10.0 km/h). Named stays as it is when
/// asked for and is otherwise left alone (named paces cannot be picked in the editor yet).
/// A zone step turned into a pace or speed step keeps the speed its zone gave it; a step
/// turned into a zone step asks for the easy zone until another one is chosen (the owner of
/// the zones writes the zone's speed in, see `Catalogue::apply_zones`; the walking speed of a
/// step without a target comes the same way).
pub fn set_target_mode(step: &mut Step, mode: TargetMode) {
    step.target = match (mode, step.target) {
        (TargetMode::Pace, Target::Pace(p)) => Target::Pace(p),
        (TargetMode::Pace, Target::Speed(s)) => Target::Pace(
            s.to_pace()
                .filter(|p| p.secs_per_km() > 0)
                .unwrap_or(DEFAULT_PACE),
        ),
        (TargetMode::Pace, Target::Zone { speed, .. }) => Target::Pace(
            speed
                .to_pace()
                .filter(|p| p.secs_per_km() > 0)
                .unwrap_or(DEFAULT_PACE),
        ),
        (TargetMode::Pace, Target::Keep | Target::NoTarget { .. } | Target::Named(_)) => {
            Target::Pace(DEFAULT_PACE)
        }
        (TargetMode::Speed, Target::Speed(s)) => Target::Speed(s),
        (TargetMode::Speed, Target::Zone { speed, .. }) => Target::Speed(snap_tenth(speed)),
        (TargetMode::Zone, target @ Target::Zone { .. }) => target,
        (TargetMode::Zone, _) => Target::Zone {
            zone: ZoneRef::Builtin(ZoneKey::Easy),
            speed: default_range(ZoneKey::Easy).mid_speed(),
        },
        (TargetMode::Speed, Target::Pace(p)) => Target::Speed(
            p.to_speed(Speed::from_centi_kmh(1))
                .unwrap_or(DEFAULT_SPEED),
        ),
        (TargetMode::Speed, Target::Keep | Target::NoTarget { .. } | Target::Named(_)) => {
            Target::Speed(DEFAULT_SPEED)
        }
        (TargetMode::Keep, _) => Target::Keep,
        (TargetMode::NoTarget, _) => Target::NoTarget {
            speed: DEFAULT_WALKING_SPEED,
        },
        (TargetMode::Named, target) => target,
    };
}

/// A text field committed on a step row. `Ok(false)`: nothing to change (the field does not
/// apply to this step, for example the end of an open step).
///
/// # Errors
///
/// The parser's message; the step is unchanged.
pub fn set_step_field(
    step: &mut Step,
    field: EditorField,
    text: &str,
    units: Units,
) -> Result<bool, String> {
    match field {
        EditorField::End => match step.end {
            StepEnd::Time(_) => step.end = StepEnd::Time(fields::parse_time(text)?),
            StepEnd::Distance(_) => step.end = StepEnd::Distance(fields::parse_distance(text)?),
            StepEnd::Open => return Ok(false),
        },
        EditorField::Target => match step.target {
            Target::Pace(_) => step.target = Target::Pace(fields::parse_pace(text, units)?),
            Target::Speed(_) => step.target = Target::Speed(fields::parse_speed(text, units)?),
            Target::Keep | Target::NoTarget { .. } | Target::Named(_) | Target::Zone { .. } => {
                return Ok(false);
            }
        },
        // The zone is chosen from the list of the zones' owner, not parsed here.
        EditorField::Zone => return Ok(false),
        EditorField::Incline => step.incline = fields::parse_incline(text)?,
        EditorField::Note => step.note = fields::parse_note(text),
        EditorField::RepeatCount => return Ok(false),
    }
    Ok(true)
}

/// What the rows are built against.
#[derive(Debug, Clone, Copy)]
pub struct RowContext<'a> {
    /// The pace zones in force, for the name and place of a zone step's zone.
    pub zones: &'a PaceZones,
    /// Display units.
    pub units: Units,
    /// Speed grid for belt speeds.
    pub increment: Speed,
    /// The user's caps.
    pub caps: UserCaps,
}

/// The rows of a workout and the message about its first step above a cap ("" when none).
#[must_use]
pub fn rows(
    workout: &Workout,
    edit_error: Option<(StepRef, &str)>,
    ctx: RowContext<'_>,
) -> (Vec<EditorRow>, String) {
    let problems = workout.problems();
    let error_at = |at: StepRef| -> String {
        if let Some((where_, message)) = edit_error
            && where_ == at
        {
            return message.to_owned();
        }
        problems
            .iter()
            .find_map(|p| match *p {
                WorkoutError::EmptyRepeat(r) if r == at => Some("This repeat group has no steps."),
                WorkoutError::TooDeep(r) if r == at => Some("Repeat groups go two levels only."),
                WorkoutError::ZeroLengthStep(r) if r == at => {
                    Some("Ends after zero time or distance.")
                }
                WorkoutError::ZeroPace(r) if r == at => Some("Pace 0:00 has no belt speed."),
                WorkoutError::Empty
                | WorkoutError::EmptyRepeat(_)
                | WorkoutError::TooDeep(_)
                | WorkoutError::ZeroLengthStep(_)
                | WorkoutError::ZeroPace(_) => None,
            })
            .unwrap_or_default()
            .to_owned()
    };
    let blocks = &workout.blocks;
    let mut rows = Vec::new();
    let mut cap_message = String::new();
    let mut number = 0usize;
    let mut push_step = |step: &Step, at: StepRef, rows: &mut Vec<EditorRow>| {
        number += 1;
        let row = step_row(step, at, blocks, ctx, error_at(at));
        if row.over_cap && cap_message.is_empty() {
            cap_message = cap_text(number, step, ctx);
        }
        rows.push(row);
    };
    let header = |at: StepRef, count: NonZeroU16, skip: bool, outer: bool| EditorRow {
        kind: EditorRowKind::Repeat,
        block: row_block(at),
        step: -1,
        in_outer: at.outer.is_some(),
        outer,
        repeat_count: int(count.get()),
        skip_last_recovery: skip,
        can_move_up: can_move(blocks, at, true),
        can_move_down: can_move(blocks, at, false),
        error: error_at(at),
        ..EditorRow::default()
    };
    // The top level, and one level down inside each outer group.
    let mut levels: Vec<(Option<usize>, usize, &Block)> = Vec::new();
    for (block, entry) in blocks.iter().enumerate() {
        levels.push((None, block, entry));
        if let Block::Outer(group) = entry {
            levels.extend(
                group
                    .blocks
                    .iter()
                    .enumerate()
                    .map(|(inner, e)| (Some(block), inner, e)),
            );
        }
    }
    for (outer, block, entry) in levels {
        let at = StepRef {
            outer,
            block,
            step: None,
        };
        match entry {
            Block::Step(step) => push_step(step, at, &mut rows),
            Block::Repeat(repeat) => {
                rows.push(header(at, repeat.count, repeat.skip_last_recovery, false));
                for (i, step) in repeat.steps.iter().enumerate() {
                    let at = StepRef {
                        step: Some(i),
                        ..at
                    };
                    push_step(step, at, &mut rows);
                }
            }
            // One inside another has no rows of its own: its header carries the problem.
            Block::Outer(group) => {
                rows.push(header(at, group.count, group.skip_last_recovery, true));
            }
        }
    }
    (rows, cap_message)
}

fn belt_speed(step: &Step, increment: Speed) -> u16 {
    target_speed(step.target, TodayOffset::NONE, increment)
}

fn over_cap(step: &Step, ctx: RowContext<'_>) -> (bool, bool) {
    let speed = belt_speed(step, ctx.increment) > ctx.caps.max_speed().centi_kmh();
    let incline = step.incline_range().0 > ctx.caps.max_incline();
    (speed, incline)
}

/// "Incline over 10 %": what asks for more than which limit; empty when nothing does.
fn over_text(speed: bool, incline: bool, ctx: RowContext<'_>) -> String {
    match (speed, incline) {
        (true, true) => "Speed and incline over limit".to_owned(),
        (true, false) => format!(
            "Speed over {}",
            fields::speed_label(ctx.caps.max_speed(), ctx.units)
        ),
        (false, true) => format!(
            "Incline over {}",
            fields::incline_label(ctx.caps.max_incline())
        ),
        (false, false) => String::new(),
    }
}

/// The inclines of a route, lowest to highest, as the field's percent: "-3 to 12", or "4" when
/// there is only one.
fn hills_text(route: &Route) -> String {
    let inclines = || route.slopes().iter().map(|s| s.incline);
    let text = |incline| fields::incline_text(Some(incline));
    match (inclines().min(), inclines().max()) {
        (Some(low), Some(high)) if low != high => format!("{} to {}", text(low), text(high)),
        (Some(only), _) => text(only),
        _ => String::new(),
    }
}

fn step_row(
    step: &Step,
    at: StepRef,
    blocks: &[Block],
    ctx: RowContext<'_>,
    error: String,
) -> EditorRow {
    let speed = belt_speed(step, ctx.increment);
    let (speed_over, incline_over) = over_cap(step, ctx);
    let zone = match step.target {
        Target::Zone { zone, .. } => Some(zone),
        _ => None,
    };
    EditorRow {
        kind: EditorRowKind::Step,
        block: row_block(at),
        step: at.step.map_or(-1, int),
        in_repeat: at.step.is_some(),
        in_outer: at.outer.is_some(),
        step_kind: step_kind(step.kind),
        end: step_end(step.end),
        end_text: match step.end {
            StepEnd::Time(t) => fields::time_text(t),
            StepEnd::Distance(d) => fields::distance_text(d),
            StepEnd::Open => String::new(),
        },
        target: target_mode(step.target),
        target_text: match step.target {
            Target::Pace(p) => fields::pace_text(p, ctx.units),
            Target::Speed(s) => fields::speed_text(s, ctx.units),
            Target::Zone { zone, .. } => ctx
                .zones
                .zone(zone)
                .map_or_else(|| ZONE_REMOVED.to_owned(), |z| z.name.clone()),
            Target::Keep | Target::NoTarget { .. } | Target::Named(_) => String::new(),
        },
        zone_index: zone.and_then(|z| ctx.zones.index_of(z)).map_or(-1, int),
        zone_removed: zone.is_some_and(|z| ctx.zones.zone(z).is_none()),
        belt_speed: int(speed),
        belt_pace_s: if speed == 0 {
            0
        } else {
            int((360_000 + u32::from(speed) / 2) / u32::from(speed))
        },
        incline_text: fields::incline_text(step.incline),
        hills: step.route.as_deref().is_some_and(Route::has_heights),
        hills_text: step
            .route
            .as_deref()
            .filter(|r| r.has_heights())
            .map(hills_text)
            .unwrap_or_default(),
        note: step.note.clone().unwrap_or_default(),
        can_move_up: can_move(blocks, at, true),
        can_move_down: can_move(blocks, at, false),
        error,
        over_cap: speed_over || incline_over,
        over_text: over_text(speed_over, incline_over, ctx),
        speed_over,
        incline_over,
        ..EditorRow::default()
    }
}

/// "Step 2 (Run) asks 16.7 km/h; it is held at your speed limit of 12.0 km/h."
fn cap_text(number: usize, step: &Step, ctx: RowContext<'_>) -> String {
    let kind = match step.kind {
        StepKind::Warmup => "Warm-up",
        StepKind::Work => "Run",
        StepKind::Recover => "Recover",
        StepKind::Cooldown => "Cool-down",
        StepKind::Other => "Step",
    };
    let (speed_over, _) = over_cap(step, ctx);
    if speed_over {
        format!(
            "Step {number} ({kind}) asks {}; it is held at your speed limit of {}.",
            fields::speed_label(
                Speed::from_centi_kmh(belt_speed(step, ctx.increment)),
                ctx.units
            ),
            fields::speed_label(ctx.caps.max_speed(), ctx.units),
        )
    } else {
        format!(
            "Step {number} ({kind}) asks {}; it is held at your incline limit of {}.",
            fields::incline_label(step.incline_range().0),
            fields::incline_label(ctx.caps.max_incline()),
        )
    }
}

#[cfg(test)]
mod tests {
    use fennecpace_core::units::Incline;
    use fennecpace_core::workout::model::WorkoutId;

    use super::*;

    fn top(block: usize) -> StepRef {
        StepRef::top(block)
    }

    fn inner(block: usize, step: usize) -> StepRef {
        StepRef::inner(block, step)
    }

    fn kind_step(kind: StepKind) -> Step {
        minute(kind)
    }

    /// Warm-up, 4 × (Work, Recover), Cool-down.
    fn sample() -> Vec<Block> {
        let mut blocks = vec![Block::Step(kind_step(StepKind::Warmup))];
        assert!(add_repeat(&mut blocks));
        blocks.push(Block::Step(kind_step(StepKind::Cooldown)));
        blocks
    }

    /// A step as its kind, a repeat group as `[a,b]`, an outer group as `{a,[b,c]}`.
    fn kinds(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|b| match b {
                Block::Step(s) => format!("{:?}", s.kind),
                Block::Repeat(r) => format!(
                    "[{}]",
                    r.steps
                        .iter()
                        .map(|s| format!("{:?}", s.kind))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                Block::Outer(o) => format!("{{{}}}", kinds(&o.blocks).join(",")),
            })
            .collect()
    }

    fn within(outer: usize, at: StepRef) -> StepRef {
        at.within(outer)
    }

    /// Warm-up, 2 × (4 × (Work, Recover), Recover), Cool-down.
    fn nested() -> Vec<Block> {
        let mut blocks = sample();
        assert!(add_repeat_to_repeat(&mut blocks, top(1)));
        assert!(add_step_to_repeat(&mut blocks, top(1)));
        blocks
    }

    #[test]
    fn repeat_in_repeat_wraps_a_group_then_adds_groups_to_it() {
        let mut blocks = sample();
        assert!(add_repeat_to_repeat(&mut blocks, top(1)));
        assert_eq!(kinds(&blocks), ["Warmup", "{[Work,Recover]}", "Cooldown"]);
        assert!(matches!(
            &blocks[1],
            Block::Outer(o) if o.count.get() == 2 && o.skip_last_recovery
        ));
        assert!(add_repeat_to_repeat(&mut blocks, top(1)));
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "{[Work,Recover],[Work,Recover]}", "Cooldown"]
        );
        // The rest between the rounds: a recovery at the end of the outer group.
        assert!(add_step_to_repeat(&mut blocks, top(1)));
        assert_eq!(
            kinds(&blocks),
            [
                "Warmup",
                "{[Work,Recover],[Work,Recover],Recover}",
                "Cooldown"
            ]
        );
        // A step for a group inside it.
        assert!(add_step_to_repeat(&mut blocks, within(1, top(0))));
        assert_eq!(
            kinds(&blocks),
            [
                "Warmup",
                "{[Work,Recover,Work],[Work,Recover],Recover}",
                "Cooldown"
            ]
        );
    }

    #[test]
    fn repeat_in_repeat_is_refused_off_a_top_level_group() {
        let mut blocks = nested();
        let before = blocks.clone();
        assert!(!add_repeat_to_repeat(&mut blocks, top(0)), "a single step");
        assert!(
            !add_repeat_to_repeat(&mut blocks, within(1, top(0))),
            "a group that is in a group already"
        );
        assert!(
            !add_repeat_to_repeat(&mut blocks, inner(1, 0)),
            "a step row"
        );
        assert!(!add_repeat_to_repeat(&mut blocks, top(9)), "no such row");
        assert_eq!(blocks, before);
    }

    #[test]
    fn a_full_workout_can_still_wrap_a_group_but_adds_none() {
        let mut blocks = sample();
        while add_step(&mut blocks) {}
        assert_eq!(step_count(&blocks), MAX_EDITOR_STEPS);
        assert!(add_repeat_to_repeat(&mut blocks, top(1)), "no step more");
        assert!(
            !add_repeat_to_repeat(&mut blocks, top(1)),
            "two more would not fit"
        );
        assert!(!add_step_to_repeat(&mut blocks, top(1)));
        assert_eq!(step_count(&blocks), MAX_EDITOR_STEPS);
    }

    #[test]
    fn blocks_of_an_outer_group_move_inside_and_leave_at_the_edges() {
        let mut blocks = nested();
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "{[Work,Recover],Recover}", "Cooldown"]
        );
        assert!(move_row(&mut blocks, within(1, top(1)), -1));
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "{Recover,[Work,Recover]}", "Cooldown"]
        );
        assert!(move_row(&mut blocks, within(1, top(0)), -1));
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "Recover", "{[Work,Recover]}", "Cooldown"]
        );
        // The group inside leaves downwards and is a top-level group again.
        assert!(move_row(&mut blocks, within(2, top(0)), 1));
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "Recover", "{}", "[Work,Recover]", "Cooldown"]
        );
        // The outer group itself swaps like any block.
        assert!(move_row(&mut blocks, top(2), 1));
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "Recover", "[Work,Recover]", "{}", "Cooldown"]
        );
    }

    #[test]
    fn steps_of_a_group_in_an_outer_group_leave_into_the_outer_group() {
        let mut blocks = nested();
        assert!(move_row(&mut blocks, within(1, inner(0, 0)), -1));
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "{Work,[Recover],Recover}", "Cooldown"]
        );
        assert!(move_row(&mut blocks, within(1, inner(1, 0)), 1));
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "{Work,[],Recover,Recover}", "Cooldown"]
        );
    }

    #[test]
    fn rows_in_an_outer_group_are_removed_and_changed_by_their_place() {
        let mut blocks = nested();
        if let Some(step) = step_mut(&mut blocks, within(1, inner(0, 1))) {
            step.kind = StepKind::Other;
        }
        if let Some(step) = step_mut(&mut blocks, within(1, top(1))) {
            step.kind = StepKind::Cooldown;
        }
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "{[Work,Other],Cooldown}", "Cooldown"]
        );
        assert!(
            step_mut(&mut blocks, within(1, top(0))).is_none(),
            "a header"
        );
        assert!(
            step_mut(&mut blocks, within(0, top(0))).is_none(),
            "no outer group there"
        );
        if let Some(group) = group_mut(&mut blocks, top(1)) {
            *group.count = NonZeroU16::MAX;
            *group.skip_last_recovery = false;
        }
        if let Some(group) = group_mut(&mut blocks, within(1, top(0))) {
            *group.count = NonZeroU16::MIN;
        }
        assert!(matches!(
            &blocks[1],
            Block::Outer(o) if o.count == NonZeroU16::MAX && !o.skip_last_recovery
                && matches!(&o.blocks[0], Block::Repeat(r) if r.count == NonZeroU16::MIN)
        ));
        assert!(
            group_mut(&mut blocks, top(0)).is_none(),
            "a step has no count"
        );
        assert!(remove(&mut blocks, within(1, inner(0, 0))));
        assert!(remove(&mut blocks, within(1, top(1))));
        assert_eq!(kinds(&blocks), ["Warmup", "{[Other]}", "Cooldown"]);
        assert!(!remove(&mut blocks, within(1, top(1))), "no such row");
        assert!(remove(&mut blocks, within(1, top(0))));
        assert_eq!(kinds(&blocks), ["Warmup", "{}", "Cooldown"]);
        assert!(remove(&mut blocks, top(1)));
        assert_eq!(kinds(&blocks), ["Warmup", "Cooldown"]);
    }

    /// The steps as they run, one by one.
    fn run(blocks: &[Block]) -> Vec<Step> {
        let plan = fennecpace_core::workout::plan::Plan::new(&Workout {
            id: WorkoutId::from_u128(1),
            name: "x".to_owned(),
            blocks: blocks.to_vec(),
        });
        let mut steps = Vec::new();
        let mut at = plan.first();
        while let Some(cursor) = at {
            steps.extend(plan.step(cursor).cloned());
            at = plan.next(cursor);
        }
        steps
    }

    #[test]
    fn split_rounds_unfolds_a_group_and_runs_the_same() {
        let mut blocks = nested();
        let before = run(&blocks);
        assert!(split_rounds(&mut blocks, top(1)));
        assert_eq!(
            kinds(&blocks),
            [
                "Warmup",
                "[Work,Recover]",
                "Recover",
                "[Work,Recover]",
                "Cooldown"
            ],
            "the last round goes without its recovery"
        );
        assert_eq!(run(&blocks), before);
        // A repeat group of steps, and one that keeps its last recovery.
        let mut blocks = sample();
        if let Some(group) = group_mut(&mut blocks, top(1)) {
            *group.skip_last_recovery = false;
        }
        let before = run(&blocks);
        assert!(split_rounds(&mut blocks, top(1)));
        assert_eq!(blocks.len(), 10);
        assert_eq!(run(&blocks), before);
    }

    #[test]
    fn split_rounds_refuses_one_round_other_rows_and_a_full_workout() {
        let mut blocks = nested();
        assert!(!split_rounds(&mut blocks, top(0)), "a single step");
        assert!(!split_rounds(&mut blocks, within(1, top(0))), "in a group");
        assert!(!split_rounds(&mut blocks, inner(1, 0)), "a step");
        assert!(!split_rounds(&mut blocks, top(9)), "no such row");
        if let Some(group) = group_mut(&mut blocks, top(1)) {
            *group.count = NonZeroU16::MIN;
        }
        assert!(!split_rounds(&mut blocks, top(1)), "one round");

        // Two steps of one group: 250 rounds fill the workout, one more does not fit.
        let mut blocks = Vec::new();
        assert!(add_repeat(&mut blocks));
        if let Some(group) = group_mut(&mut blocks, top(0)) {
            *group.count = NonZeroU16::new(251).unwrap_or(NonZeroU16::MIN);
        }
        assert!(!split_rounds(&mut blocks, top(0)));
        assert_eq!(blocks.len(), 1, "unchanged");
        if let Some(group) = group_mut(&mut blocks, top(0)) {
            *group.count = NonZeroU16::new(250).unwrap_or(NonZeroU16::MIN);
        }
        assert!(split_rounds(&mut blocks, top(0)));
        assert_eq!(step_count(&blocks), MAX_EDITOR_STEPS - 1);
    }

    #[test]
    fn the_suggested_incline_grows_with_the_speed_up_to_three_percent() {
        let at = |centi| suggested_incline(Speed::from_centi_kmh(centi)).deci_percent();
        assert_eq!(at(0), 0);
        assert_eq!(at(600), 0);
        assert_eq!(at(1000), 5);
        assert_eq!(at(1400), 10);
        assert_eq!(at(1600), 15);
        assert_eq!(at(1800), 20);
        assert_eq!(at(2200), 30);
        assert_eq!(at(u16::MAX), 30);
    }

    #[test]
    fn suggested_inclines_go_to_every_step_with_a_speed_within_the_limit() {
        let mut blocks = nested();
        if let Some(step) = step_mut(&mut blocks, within(1, inner(0, 0))) {
            step.target = Target::Speed(Speed::from_centi_kmh(1800));
        }
        if let Some(step) = step_mut(&mut blocks, within(1, inner(0, 1))) {
            step.target = Target::Pace(Pace::from_secs_per_km(360));
        }
        let max = Incline::from_deci_percent(15);
        assert!(suggest_inclines(&mut blocks, max));
        let inclines: Vec<_> = blocks
            .iter()
            .flat_map(Block::steps)
            .map(|s| s.incline.map(Incline::deci_percent))
            .collect();
        assert_eq!(inclines, [None, Some(15), Some(5), None, None]);
        assert!(
            !suggest_inclines(&mut blocks, max),
            "nothing left to change"
        );
    }

    #[test]
    fn row_numbers_carry_the_outer_group_and_read_back() {
        for at in [
            top(0),
            inner(3, 7),
            within(0, top(0)),
            within(5, inner(2, 4)),
            within(32766, top(65535)),
        ] {
            let block = row_block(at);
            assert_eq!(row_ref(block, at.step.map_or(-1, int)), Some(at), "{at:?}");
        }
        assert_eq!(row_block(top(4)), 4, "a top-level block is its index");
        // One past what fits names no row.
        assert_eq!(row_block(top(65536)), -1);
        assert_eq!(row_block(within(32767, top(0))), -1);
        assert_eq!(row_ref(-1, -1), None);
        assert_eq!(row_ref(0, -2), None);
    }

    #[test]
    fn rows_of_an_outer_group_follow_its_header_in_order() {
        let workout = Workout {
            id: WorkoutId::from_u128(1),
            name: "x".to_owned(),
            blocks: nested(),
        };
        let zones = PaceZones::default();
        let ctx = RowContext {
            zones: &zones,
            units: Units::Metric,
            increment: Speed::from_centi_kmh(10),
            caps: UserCaps::new(Speed::from_centi_kmh(1200), Incline::from_deci_percent(100)),
        };
        let (rows, _) = rows(&workout, None, ctx);
        let shape: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.kind,
                    row_ref(r.block, r.step),
                    r.outer,
                    r.in_outer,
                    r.in_repeat,
                )
            })
            .collect();
        use EditorRowKind::{Repeat, Step};
        assert_eq!(
            shape,
            [
                (Step, Some(top(0)), false, false, false),
                (Repeat, Some(top(1)), true, false, false),
                (Repeat, Some(within(1, top(0))), false, true, false),
                (Step, Some(within(1, inner(0, 0))), false, true, true),
                (Step, Some(within(1, inner(0, 1))), false, true, true),
                (Step, Some(within(1, top(1))), false, true, false),
                (Step, Some(top(2)), false, false, false),
            ]
        );
        assert_eq!(rows[1].repeat_count, 2);
        assert_eq!(rows[2].repeat_count, 4);
        // Rows in a group can always move: at its edge they leave it.
        assert!(rows[2].can_move_up && rows[5].can_move_down);
    }

    #[test]
    fn problems_of_groups_in_groups_land_on_their_headers() {
        let mut blocks = nested();
        assert!(remove(&mut blocks, within(1, inner(0, 0))));
        assert!(remove(&mut blocks, within(1, inner(0, 0))));
        if let Block::Outer(group) = &mut blocks[1] {
            group.blocks.push(Block::Outer(OuterRepeat {
                count: NonZeroU16::MIN,
                blocks: vec![],
                skip_last_recovery: true,
            }));
        }
        blocks.push(Block::Outer(OuterRepeat {
            count: NonZeroU16::MIN,
            blocks: vec![],
            skip_last_recovery: true,
        }));
        let workout = Workout {
            id: WorkoutId::from_u128(1),
            name: "x".to_owned(),
            blocks,
        };
        let zones = PaceZones::default();
        let ctx = RowContext {
            zones: &zones,
            units: Units::Metric,
            increment: Speed::from_centi_kmh(10),
            caps: UserCaps::new(Speed::from_centi_kmh(1200), Incline::from_deci_percent(100)),
        };
        let (rows, _) = rows(&workout, None, ctx);
        let errors: Vec<_> = rows
            .iter()
            .filter(|r| !r.error.is_empty())
            .map(|r| (row_ref(r.block, r.step), r.error.as_str()))
            .collect();
        assert_eq!(
            errors,
            [
                (Some(within(1, top(0))), "This repeat group has no steps."),
                (Some(within(1, top(2))), "Repeat groups go two levels only."),
                (Some(top(3)), "This repeat group has no steps."),
            ]
        );
    }

    #[test]
    fn top_level_rows_swap_with_the_neighbouring_block() {
        let mut blocks = sample();
        assert!(move_row(&mut blocks, top(1), -1));
        assert_eq!(kinds(&blocks), ["[Work,Recover]", "Warmup", "Cooldown"]);
        assert!(!move_row(&mut blocks, top(0), -1), "first cannot move up");
        assert!(!move_row(&mut blocks, top(2), 1), "last cannot move down");
    }

    #[test]
    fn group_steps_move_inside_and_leave_at_the_edges() {
        let mut blocks = sample();
        assert!(move_row(&mut blocks, inner(1, 0), 1));
        assert_eq!(kinds(&blocks), ["Warmup", "[Recover,Work]", "Cooldown"]);
        assert!(move_row(&mut blocks, inner(1, 0), -1));
        assert_eq!(kinds(&blocks), ["Warmup", "Recover", "[Work]", "Cooldown"]);
        assert!(move_row(&mut blocks, inner(2, 0), 1));
        assert_eq!(
            kinds(&blocks),
            ["Warmup", "Recover", "[]", "Work", "Cooldown"]
        );
    }

    #[test]
    fn zero_delta_and_missing_rows_do_not_move() {
        let mut blocks = sample();
        assert!(!move_row(&mut blocks, top(1), 0));
        assert!(!move_row(&mut blocks, top(9), 1));
        assert!(!move_row(&mut blocks, inner(1, 2), -1));
        assert!(
            !move_row(&mut blocks, inner(0, 0), -1),
            "a top-level step has no inner rows"
        );
    }

    #[test]
    fn removing_a_header_removes_the_group_and_the_last_step_leaves_it_empty() {
        let mut blocks = sample();
        assert!(remove(&mut blocks, inner(1, 1)));
        assert!(remove(&mut blocks, inner(1, 0)));
        assert_eq!(kinds(&blocks), ["Warmup", "[]", "Cooldown"]);
        assert!(remove(&mut blocks, top(1)));
        assert_eq!(kinds(&blocks), ["Warmup", "Cooldown"]);
        assert!(!remove(&mut blocks, top(2)));
    }

    #[test]
    fn five_hundred_steps_fit_and_the_next_is_refused() {
        let mut blocks = Vec::new();
        for _ in 0..MAX_EDITOR_STEPS - 1 {
            assert!(add_step(&mut blocks));
        }
        assert!(!add_repeat(&mut blocks), "two more would be 501");
        assert!(add_step(&mut blocks));
        assert_eq!(step_count(&blocks), MAX_EDITOR_STEPS);
        assert!(!add_step(&mut blocks));
        assert_eq!(step_count(&blocks), MAX_EDITOR_STEPS);
    }

    #[test]
    fn group_steps_count_once_not_per_round() {
        assert_eq!(step_count(&sample()), 4);
    }

    #[test]
    fn end_changes_keep_a_time_and_set_defaults() {
        let mut step = minute(StepKind::Work);
        set_end(&mut step, view::StepEnd::Time);
        assert_eq!(step.end, StepEnd::Time(Duration::from_secs(60)));
        set_end(&mut step, view::StepEnd::Distance);
        assert_eq!(
            step.end,
            StepEnd::Distance(fennecpace_core::units::Distance::from_metres(1000))
        );
        set_end(&mut step, view::StepEnd::Time);
        assert_eq!(step.end, StepEnd::Time(Duration::from_secs(300)));
        set_end(&mut step, view::StepEnd::Open);
        assert_eq!(step.end, StepEnd::Open);
    }

    #[test]
    fn target_mode_converts_between_pace_and_speed() {
        let mut step = minute(StepKind::Work);
        set_target_mode(&mut step, TargetMode::Pace);
        assert_eq!(step.target, Target::Pace(Pace::from_secs_per_km(360)));
        set_target_mode(&mut step, TargetMode::Speed);
        assert_eq!(step.target, Target::Speed(Speed::from_centi_kmh(1000)));
        step.target = Target::Speed(Speed::from_centi_kmh(1200));
        set_target_mode(&mut step, TargetMode::Pace);
        assert_eq!(step.target, Target::Pace(Pace::from_secs_per_km(300)));
        set_target_mode(&mut step, TargetMode::Keep);
        assert_eq!(step.target, Target::Keep);
        set_target_mode(&mut step, TargetMode::Speed);
        assert_eq!(step.target, Target::Speed(DEFAULT_SPEED));
    }

    #[test]
    fn rows_flatten_groups_and_format_in_display_units() {
        let mut blocks = sample();
        if let Some(step) = step_mut(&mut blocks, inner(1, 0)) {
            step.target = Target::Pace(Pace::from_secs_per_km(215));
            step.incline = Some(Incline::from_deci_percent(10));
        }
        let workout = Workout {
            id: WorkoutId::from_u128(1),
            name: "x".to_owned(),
            blocks,
        };
        let zones = PaceZones::default();
        let ctx = RowContext {
            zones: &zones,
            units: Units::Metric,
            increment: Speed::from_centi_kmh(10),
            caps: UserCaps::new(Speed::from_centi_kmh(1200), Incline::from_deci_percent(100)),
        };
        let (rows, cap) = rows(&workout, None, ctx);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[1].kind, EditorRowKind::Repeat);
        assert_eq!(rows[1].repeat_count, 4);
        assert!(rows[1].skip_last_recovery);
        let work = &rows[2];
        assert_eq!((work.block, work.step, work.in_repeat), (1, 0, true));
        assert_eq!(work.end_text, "1:00");
        assert_eq!(work.target, TargetMode::Pace);
        assert_eq!(work.target_text, "3:35");
        assert_eq!(work.belt_speed, 1670);
        // 16.7 km/h really gives 3:36 /km.
        assert_eq!(work.belt_pace_s, 216);
        assert_eq!(work.incline_text, "1");
        assert!(work.over_cap && work.speed_over && !work.incline_over);
        assert_eq!(work.over_text, "Speed over 12.0 km/h");
        assert_eq!(rows[0].belt_speed, 0, "keep");
        assert_eq!(rows[0].belt_pace_s, 0);
        assert!(!rows[0].can_move_up);
        assert!(rows[4].can_move_up && !rows[4].can_move_down);
        assert_eq!(
            cap,
            "Step 2 (Run) asks 16.7 km/h; it is held at your speed limit of 12.0 km/h."
        );
    }

    #[test]
    fn incline_above_the_cap_is_named_in_the_message() {
        let mut step = default_step();
        step.incline = Some(Incline::from_deci_percent(120));
        step.kind = StepKind::Cooldown;
        let workout = Workout {
            id: WorkoutId::from_u128(1),
            name: "x".to_owned(),
            blocks: vec![Block::Step(default_step()), Block::Step(step)],
        };
        let zones = PaceZones::default();
        let ctx = RowContext {
            zones: &zones,
            units: Units::Metric,
            increment: Speed::from_centi_kmh(10),
            caps: UserCaps::new(Speed::from_centi_kmh(1200), Incline::from_deci_percent(100)),
        };
        let (rows, cap) = rows(&workout, None, ctx);
        assert!(!rows[0].over_cap);
        assert!(rows[1].over_cap && rows[1].incline_over && !rows[1].speed_over);
        assert_eq!(rows[1].over_text, "Incline over 10 %");
        assert_eq!(
            cap,
            "Step 2 (Cool-down) asks 12 %; it is held at your incline limit of 10 %."
        );
    }

    #[test]
    fn validation_problems_land_on_their_rows() {
        let mut blocks = vec![Block::Step(default_step())];
        assert!(add_repeat(&mut blocks));
        assert!(remove(&mut blocks, inner(1, 0)));
        assert!(remove(&mut blocks, inner(1, 0)));
        if let Some(step) = step_mut(&mut blocks, top(0)) {
            step.end = StepEnd::Time(Duration::ZERO);
        }
        let workout = Workout {
            id: WorkoutId::from_u128(1),
            name: "x".to_owned(),
            blocks,
        };
        let zones = PaceZones::default();
        let ctx = RowContext {
            zones: &zones,
            units: Units::Metric,
            increment: Speed::from_centi_kmh(10),
            caps: UserCaps::new(Speed::from_centi_kmh(1200), Incline::from_deci_percent(100)),
        };
        let (rows, _) = rows(&workout, Some((top(1), "Rounds: bad.")), ctx);
        assert_eq!(rows[0].error, "Ends after zero time or distance.");
        assert_eq!(rows[1].error, "Rounds: bad.", "the edit error comes first");
        let (rows, _) = super::rows(&workout, None, ctx);
        assert_eq!(rows[1].error, "This repeat group has no steps.");
    }
}
