//! The workout editor: edits on a workout's blocks and the flattened rows the UI shows.
//!
//! A row is addressed like [`StepRef`]: `block` indexes the blocks, `step` is the step inside a
//! repeat group, `None` for a top-level step and for a repeat group's header row.
//!
//! Moves: a top-level row (a step or a whole group) swaps with the neighbouring block. A step in
//! a group moves inside it; the first step moving up leaves the group and becomes a block just
//! before it, the last one moving down a block just after it. Removing a header removes the whole
//! group; removing the last step of a group leaves an empty group, which validation reports.

use std::num::NonZeroU16;
use std::time::Duration;

use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::{Pace, Speed};
use fennecpace_core::workout::model::{
    Block, Repeat, Step, StepEnd, StepKind, StepRef, Target, Workout, WorkoutError,
};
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
    blocks
        .iter()
        .map(|b| match b {
            Block::Step(_) => 1,
            Block::Repeat(r) => r.steps.len(),
        })
        .sum()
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

/// A repeat group at the end: 4 × (Work 1:00 + Recover 1:00), skip last recovery on.
pub fn add_repeat(blocks: &mut Vec<Block>) -> bool {
    if !room(blocks, 2) {
        return false;
    }
    blocks.push(Block::Repeat(Repeat {
        count: NonZeroU16::new(NEW_REPEAT_ROUNDS).unwrap_or(NonZeroU16::MIN),
        steps: vec![minute(StepKind::Work), minute(StepKind::Recover)],
        skip_last_recovery: true,
    }));
    true
}

/// A Work 1:00 step at the end of the group in `block`.
pub fn add_step_to_repeat(blocks: &mut [Block], block: usize) -> bool {
    if !room(blocks, 1) {
        return false;
    }
    match blocks.get_mut(block) {
        Some(Block::Repeat(repeat)) => {
            repeat.steps.push(minute(StepKind::Work));
            true
        }
        Some(Block::Step(_)) | None => false,
    }
}

/// Whether `at` names a row: a block, or a step of a repeat group.
fn exists(blocks: &[Block], at: StepRef) -> bool {
    match (blocks.get(at.block), at.step) {
        (Some(_), None) => true,
        (Some(Block::Repeat(r)), Some(i)) => i < r.steps.len(),
        (Some(Block::Step(_)) | None, _) => false,
    }
}

/// Removes a row.
pub fn remove(blocks: &mut Vec<Block>, at: StepRef) -> bool {
    if !exists(blocks, at) {
        return false;
    }
    match at.step {
        None => {
            blocks.remove(at.block);
        }
        Some(i) => {
            if let Some(Block::Repeat(r)) = blocks.get_mut(at.block) {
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
    match at.step {
        // Steps in a group can always move: at its edge they leave it.
        Some(_) => true,
        None if up => at.block > 0,
        None => at.block + 1 < blocks.len(),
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
        let other = if up { at.block - 1 } else { at.block + 1 };
        blocks.swap(at.block, other);
        return true;
    };
    let Some(Block::Repeat(repeat)) = blocks.get_mut(at.block) else {
        return false;
    };
    let last = repeat.steps.len() - 1;
    match (up, i) {
        (true, 0) => {
            let step = repeat.steps.remove(0);
            blocks.insert(at.block, Block::Step(step));
        }
        (false, i) if i == last => {
            let step = repeat.steps.remove(i);
            blocks.insert(at.block + 1, Block::Step(step));
        }
        (true, i) => repeat.steps.swap(i, i - 1),
        (false, i) => repeat.steps.swap(i, i + 1),
    }
    true
}

/// The step a row shows, if it shows one.
pub fn step_mut(blocks: &mut [Block], at: StepRef) -> Option<&mut Step> {
    match (blocks.get_mut(at.block)?, at.step) {
        (Block::Step(step), None) => Some(step),
        (Block::Repeat(r), Some(i)) => r.steps.get_mut(i),
        (Block::Step(_), Some(_)) | (Block::Repeat(_), None) => None,
    }
}

/// The repeat group whose header is in `block`.
pub fn repeat_mut(blocks: &mut [Block], block: usize) -> Option<&mut Repeat> {
    match blocks.get_mut(block)? {
        Block::Repeat(r) => Some(r),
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
/// the zones writes the zone's speed in, see `Catalogue::apply_zones`).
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
        (TargetMode::Pace, Target::Keep | Target::Named(_)) => Target::Pace(DEFAULT_PACE),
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
        (TargetMode::Speed, Target::Keep | Target::Named(_)) => Target::Speed(DEFAULT_SPEED),
        (TargetMode::Keep, _) => Target::Keep,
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
            Target::Keep | Target::Named(_) | Target::Zone { .. } => return Ok(false),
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
                WorkoutError::EmptyRepeat { block } if at.step.is_none() && block == at.block => {
                    Some("This repeat group has no steps.")
                }
                WorkoutError::ZeroLengthStep(r) if r == at => {
                    Some("Ends after zero time or distance.")
                }
                WorkoutError::ZeroPace(r) if r == at => Some("Pace 0:00 has no belt speed."),
                WorkoutError::Empty
                | WorkoutError::EmptyRepeat { .. }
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
    for (block, entry) in blocks.iter().enumerate() {
        let at = StepRef { block, step: None };
        match entry {
            Block::Step(step) => push_step(step, at, &mut rows),
            Block::Repeat(repeat) => {
                rows.push(EditorRow {
                    kind: EditorRowKind::Repeat,
                    block: int(block),
                    step: -1,
                    repeat_count: int(repeat.count.get()),
                    skip_last_recovery: repeat.skip_last_recovery,
                    can_move_up: can_move(blocks, at, true),
                    can_move_down: can_move(blocks, at, false),
                    error: error_at(at),
                    ..EditorRow::default()
                });
                for (i, step) in repeat.steps.iter().enumerate() {
                    push_step(
                        step,
                        StepRef {
                            block,
                            step: Some(i),
                        },
                        &mut rows,
                    );
                }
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
    let incline = step
        .incline
        .is_some_and(|i| i.deci_percent() > ctx.caps.max_incline().deci_percent());
    (speed, incline)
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
        block: int(at.block),
        step: at.step.map_or(-1, int),
        in_repeat: at.step.is_some(),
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
            Target::Keep | Target::Named(_) => String::new(),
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
        note: step.note.clone().unwrap_or_default(),
        can_move_up: can_move(blocks, at, true),
        can_move_down: can_move(blocks, at, false),
        error,
        over_cap: speed_over || incline_over,
        ..EditorRow::default()
    }
}

/// "Step 2 (Run) asks 16.7 km/h; it is held at your speed cap of 12.0 km/h."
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
            "Step {number} ({kind}) asks {}; it is held at your speed cap of {}.",
            fields::speed_label(
                Speed::from_centi_kmh(belt_speed(step, ctx.increment)),
                ctx.units
            ),
            fields::speed_label(ctx.caps.max_speed(), ctx.units),
        )
    } else {
        format!(
            "Step {number} ({kind}) asks {}; it is held at your incline cap of {}.",
            step.incline.map_or_else(String::new, fields::incline_label),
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
        StepRef { block, step: None }
    }

    fn inner(block: usize, step: usize) -> StepRef {
        StepRef {
            block,
            step: Some(step),
        }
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
            })
            .collect()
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
        assert!(work.over_cap);
        assert_eq!(rows[0].belt_speed, 0, "keep");
        assert_eq!(rows[0].belt_pace_s, 0);
        assert!(!rows[0].can_move_up);
        assert!(rows[4].can_move_up && !rows[4].can_move_down);
        assert_eq!(
            cap,
            "Step 2 (Run) asks 16.7 km/h; it is held at your speed cap of 12.0 km/h."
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
        assert!(rows[1].over_cap);
        assert_eq!(
            cap,
            "Step 2 (Cool-down) asks 12 %; it is held at your incline cap of 10 %."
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
