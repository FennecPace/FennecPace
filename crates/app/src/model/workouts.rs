//! The workout list: the user's saved workouts, then (only while the user has asked for them
//! with "From template") the built-in templates; the selection, names, delete with undo, the
//! editor's edits and the shorthand paste field.
//!
//! A fresh install lists nothing: the templates are hidden until shown. Templates are
//! read-only: every edit of one is ignored; Duplicate makes an editable copy.
//! Every method that changes the saved workouts returns `true`; the caller then stores them.

use std::time::Duration;

use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::model::{
    Block, Step, StepEnd, StepKind, StepRef, Target, Workout, WorkoutId,
};
use fennecpace_core::workout::plan::Plan;
use fennecpace_core::workout::quick::QuickEntry;
use fennecpace_core::workout::target::{PaceTable, TodayOffset, resolve};
use fennecpace_core::workout::templates::{
    DistanceRepeats, HillPyramid, Progression, TimeRepeats, reference,
};

use super::editor::{self, MAX_EDITOR_STEPS};
use super::fields::{self, MAX_NAME_CHARS};
use super::types::Units;
use super::view::{self, EditorField, ProfileBar, TargetMode, WorkoutSummary, int};

/// Most steps of an expanded plan that are looked at for summaries and shown in lists. A repeat
/// count can reach 65535, so the expanded list is cut here; runs are not affected.
pub const MAX_STEPS: usize = 1000;

/// Speed grid used for previews while no machine is connected (0.1 km/h).
pub const PREVIEW_INCREMENT: Speed = Speed::from_centi_kmh(10);

/// Lowest id given to a saved workout. The templates use 1 to 5.
pub const FIRST_SAVED_ID: u128 = 0x100;

/// Shown when a rename leaves no name.
pub const NAME_REQUIRED: &str = "A workout needs a name.";

/// One workout of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Key for the UI: the template key, or the saved workout's id in 32 hex digits.
    pub key: &'a str,
    /// The workout.
    pub workout: &'a Workout,
    /// A built-in template (read-only).
    pub builtin: bool,
}

/// The UI key of a saved workout: its id in 32 hex digits.
#[must_use]
pub fn id_key(id: WorkoutId) -> String {
    format!("{:032x}", id.as_u128())
}

/// The last delete, for undo.
#[derive(Debug, Clone)]
struct Deleted {
    index: usize,
    workout: Workout,
}

/// The list, the selection and the editor state. See the [module documentation](self).
#[derive(Debug, Clone)]
pub struct Catalogue {
    saved: Vec<Workout>,
    /// Keys of `saved`, kept in step with it.
    saved_keys: Vec<String>,
    templates: Vec<(String, Workout)>,
    /// The templates are listed after the saved workouts.
    templates_shown: bool,
    /// Index into saved followed by the shown templates; may lie past the end when the list
    /// is empty (then nothing is selected).
    selected: usize,
    name_error: String,
    paste_error: String,
    /// A refused field edit and the row it belongs to.
    edit_error: Option<(StepRef, String)>,
    deleted: Option<Deleted>,
    next_id: u128,
}

impl Default for Catalogue {
    fn default() -> Self {
        Self::new()
    }
}

impl Catalogue {
    /// No saved workouts and the five built-in templates, hidden.
    #[must_use]
    pub fn new() -> Self {
        let templates = [
            ("reference", reference(WorkoutId::from_u128(1))),
            (
                "hill-pyramid",
                HillPyramid::default().workout(WorkoutId::from_u128(2)),
            ),
            (
                "time-repeats",
                TimeRepeats::default().workout(WorkoutId::from_u128(3)),
            ),
            (
                "distance-repeats",
                DistanceRepeats::default().workout(WorkoutId::from_u128(4)),
            ),
            (
                "progression",
                Progression::default().workout(WorkoutId::from_u128(5)),
            ),
        ];
        Self {
            saved: Vec::new(),
            saved_keys: Vec::new(),
            templates: templates
                .into_iter()
                .map(|(key, workout)| (key.to_owned(), workout))
                .collect(),
            templates_shown: false,
            selected: 0,
            name_error: String::new(),
            paste_error: String::new(),
            edit_error: None,
            deleted: None,
            next_id: FIRST_SAVED_ID,
        }
    }

    /// The same list with these saved workouts in front of the templates; the first is
    /// selected (nothing when there are none). New ids continue above the largest loaded one.
    #[must_use]
    pub fn with_saved(mut self, saved: Vec<Workout>) -> Self {
        self.next_id = saved
            .iter()
            .map(|w| w.id.as_u128())
            .max()
            .map_or(FIRST_SAVED_ID, |max| {
                max.saturating_add(1).max(FIRST_SAVED_ID)
            });
        self.saved = saved;
        self.rekey();
        self.selected = 0;
        self
    }

    fn rekey(&mut self) {
        self.saved_keys = self.saved.iter().map(|w| id_key(w.id)).collect();
    }

    /// The saved workouts, in list order.
    #[must_use]
    pub fn saved(&self) -> &[Workout] {
        &self.saved
    }

    /// Number of entries: the saved workouts, plus the templates while they are shown.
    #[must_use]
    pub fn len(&self) -> usize {
        self.saved.len() + self.shown_templates().len()
    }

    fn shown_templates(&self) -> &[(String, Workout)] {
        if self.templates_shown {
            &self.templates
        } else {
            &[]
        }
    }

    /// Whether the templates are listed.
    #[must_use]
    pub const fn templates_shown(&self) -> bool {
        self.templates_shown
    }

    /// Shows or hides the templates. Showing selects the first template; hiding while a
    /// template is selected selects the first saved workout (nothing when there is none).
    pub fn show_templates(&mut self, on: bool) {
        if self.templates_shown == on {
            return;
        }
        self.templates_shown = on;
        if on {
            self.select_index(self.saved.len());
        } else if self.selected >= self.saved.len() {
            self.select_index(0);
        }
    }

    /// True without saved workouts while the templates are hidden.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The entry at `index`.
    #[must_use]
    pub fn entry(&self, index: usize) -> Option<Entry<'_>> {
        if let Some(workout) = self.saved.get(index) {
            return Some(Entry {
                key: self.saved_keys.get(index).map_or("", String::as_str),
                workout,
                builtin: false,
            });
        }
        let (key, workout) = self.shown_templates().get(index - self.saved.len())?;
        Some(Entry {
            key,
            workout,
            builtin: true,
        })
    }

    /// Every entry, saved first.
    pub fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        (0..self.len()).filter_map(|i| self.entry(i))
    }

    /// Selected index.
    #[must_use]
    pub const fn selected_index(&self) -> usize {
        self.selected
    }

    /// The selected entry.
    #[must_use]
    pub fn selected(&self) -> Option<Entry<'_>> {
        self.entry(self.selected)
    }

    /// The selected workout: what the editor shows and Start runs.
    #[must_use]
    pub fn shown(&self) -> Option<&Workout> {
        self.selected().map(|e| e.workout)
    }

    /// The problem with the name typed last, "" when none.
    #[must_use]
    pub fn name_error(&self) -> &str {
        &self.name_error
    }

    /// The paste field's problem, "" when none.
    #[must_use]
    pub fn paste_error(&self) -> &str {
        &self.paste_error
    }

    /// The refused field edit and its row.
    #[must_use]
    pub fn edit_error(&self) -> Option<(StepRef, &str)> {
        self.edit_error
            .as_ref()
            .map(|(at, message)| (*at, message.as_str()))
    }

    /// The undo notice, "" when none.
    #[must_use]
    pub fn undo_text(&self) -> String {
        self.deleted
            .as_ref()
            .map_or_else(String::new, |d| format!("Deleted “{}”", d.workout.name))
    }

    fn index(index: i32, len: usize) -> Option<usize> {
        usize::try_from(index).ok().filter(|&i| i < len)
    }

    /// Selects an entry; an index outside the list is ignored. Clears the editor messages.
    pub fn select(&mut self, index: i32) {
        if let Some(index) = Self::index(index, self.len()) {
            self.select_index(index);
        }
    }

    fn select_index(&mut self, index: usize) {
        self.selected = index;
        self.name_error.clear();
        self.paste_error.clear();
        self.edit_error = None;
    }

    fn fresh_id(&mut self) -> WorkoutId {
        loop {
            let candidate = self.next_id;
            self.next_id = match self.next_id.checked_add(1) {
                Some(next) => next,
                None => FIRST_SAVED_ID,
            };
            if !self.saved.iter().any(|w| w.id.as_u128() == candidate) {
                return WorkoutId::from_u128(candidate);
            }
        }
    }

    /// `base`, or `base 2`, `base 3`, ...: the first name no entry has, cut to fit
    /// [`MAX_NAME_CHARS`].
    fn unique_name(&self, base: &str) -> String {
        let taken = |name: &str| self.entries().any(|e| e.workout.name == name);
        (1..=self.len() + 1)
            .map(|n| {
                let suffix = if n == 1 {
                    String::new()
                } else {
                    format!(" {n}")
                };
                let room = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
                format!("{}{suffix}", fields::cut(base, room).trim_end())
            })
            .find(|name| !taken(name))
            .unwrap_or_else(|| fields::cut(base, MAX_NAME_CHARS))
    }

    /// Appends a saved workout and selects it. The templates are hidden again: the new
    /// workout is what the user works on now.
    fn add_saved(&mut self, name: &str, blocks: Vec<Block>) {
        self.templates_shown = false;
        let workout = Workout {
            id: self.fresh_id(),
            name: self.unique_name(name),
            blocks,
        };
        self.saved.push(workout);
        self.rekey();
        self.select_index(self.saved.len() - 1);
    }

    /// A new saved workout "New workout" with one step (Work, 5:00, keep), selected.
    pub fn new_workout(&mut self) -> bool {
        self.add_saved("New workout", vec![Block::Step(editor::default_step())]);
        true
    }

    /// A copy of any entry, saved and selected: a saved workout as "<name> copy", a template
    /// under its own name.
    pub fn duplicate(&mut self, index: i32) -> bool {
        let Some(entry) = Self::index(index, self.len()).and_then(|i| self.entry(i)) else {
            return false;
        };
        let name = if entry.builtin {
            entry.workout.name.clone()
        } else {
            format!("{} copy", entry.workout.name)
        };
        let blocks = entry.workout.blocks.clone();
        self.add_saved(&name, blocks);
        true
    }

    /// Renames a saved workout: trimmed and cut to [`MAX_NAME_CHARS`]. An empty name is
    /// refused with [`NAME_REQUIRED`]; templates are ignored.
    pub fn rename(&mut self, index: i32, name: &str) -> bool {
        let Some(workout) =
            Self::index(index, self.saved.len()).and_then(|i| self.saved.get_mut(i))
        else {
            return false;
        };
        let name = name.trim();
        if name.is_empty() {
            NAME_REQUIRED.clone_into(&mut self.name_error);
            return false;
        }
        self.name_error.clear();
        let name = fields::cut(name, MAX_NAME_CHARS);
        if workout.name == name {
            return false;
        }
        workout.name = name;
        true
    }

    /// Deletes a saved workout and keeps it for one undo. A selected workout that is deleted
    /// passes the selection to the entry now at its index if that is saved, else to the
    /// previous saved one, else to the first shown template, else to nothing. Another
    /// selection stays on its workout.
    pub fn delete(&mut self, index: i32) -> bool {
        let Some(index) = Self::index(index, self.saved.len()) else {
            return false;
        };
        let workout = self.saved.remove(index);
        self.rekey();
        self.deleted = Some(Deleted { index, workout });
        if self.selected == index {
            let next = if index < self.saved.len() {
                index
            } else {
                // The previous saved one, or (with none left) index 0: the first shown
                // template, or nothing.
                index.saturating_sub(1)
            };
            self.select_index(next);
        } else if self.selected > index {
            self.selected -= 1;
        }
        true
    }

    /// Restores the last deleted workout at its old place and selects it.
    pub fn undo_delete(&mut self) -> bool {
        let Some(Deleted { index, workout }) = self.deleted.take() else {
            return false;
        };
        let index = index.min(self.saved.len());
        self.saved.insert(index, workout);
        self.rekey();
        self.select_index(index);
        true
    }

    /// Hides the undo notice.
    pub fn dismiss_undo(&mut self) {
        self.deleted = None;
    }

    /// The selected saved workout's blocks; `None` for a template.
    fn editable(&mut self) -> Option<&mut Vec<Block>> {
        self.saved.get_mut(self.selected).map(|w| &mut w.blocks)
    }

    /// A structural edit (add, remove, move): row positions change, so a field error goes.
    pub fn edit_structure(&mut self, edit: impl FnOnce(&mut Vec<Block>) -> bool) -> bool {
        let Some(blocks) = self.editable() else {
            return false;
        };
        let changed = edit(blocks);
        if changed {
            self.edit_error = None;
        }
        changed
    }

    /// An edit of one row. A refused edit leaves the workout as it was and puts its message on
    /// the row; a successful one clears that row's message.
    pub fn edit_row(
        &mut self,
        at: StepRef,
        edit: impl FnOnce(&mut Vec<Block>) -> Result<bool, String>,
    ) -> bool {
        let Some(blocks) = self.editable() else {
            return false;
        };
        match edit(blocks) {
            Ok(changed) => {
                if self.edit_error.as_ref().is_some_and(|(row, _)| *row == at) {
                    self.edit_error = None;
                }
                changed
            }
            Err(message) => {
                self.edit_error = Some((at, message));
                false
            }
        }
    }

    /// A text field committed in the editor.
    pub fn set_field(&mut self, at: StepRef, field: EditorField, text: &str, units: Units) -> bool {
        self.edit_row(at, |blocks| {
            if field == EditorField::RepeatCount {
                let Some(repeat) = at
                    .step
                    .is_none()
                    .then(|| editor::repeat_mut(blocks, at.block))
                    .flatten()
                else {
                    return Ok(false);
                };
                let count = fields::parse_count(text)?;
                let changed = repeat.count != count;
                repeat.count = count;
                return Ok(changed);
            }
            let Some(step) = editor::step_mut(blocks, at) else {
                return Ok(false);
            };
            let mut edited = step.clone();
            if !editor::set_step_field(&mut edited, field, text, units)? {
                return Ok(false);
            }
            let changed = *step != edited;
            *step = edited;
            Ok(changed)
        })
    }

    /// A step's kind, end mode or target mode.
    pub fn set_step(
        &mut self,
        at: StepRef,
        change: impl FnOnce(&mut fennecpace_core::workout::model::Step),
    ) -> bool {
        self.edit_row(at, |blocks| {
            let Some(step) = editor::step_mut(blocks, at) else {
                return Ok(false);
            };
            let before = step.clone();
            change(step);
            Ok(*step != before)
        })
    }

    /// *Skip last recovery* of the group in `block`.
    pub fn set_skip_last_recovery(&mut self, block: usize, on: bool) -> bool {
        self.edit_row(StepRef { block, step: None }, |blocks| {
            let Some(repeat) = editor::repeat_mut(blocks, block) else {
                return Ok(false);
            };
            let changed = repeat.skip_last_recovery != on;
            repeat.skip_last_recovery = on;
            Ok(changed)
        })
    }

    /// Parses and checks pasted shorthand.
    fn parse_paste(text: &str) -> Result<Vec<Block>, String> {
        let entry: QuickEntry = text.parse().map_err(|e| sentence(&format!("{e}")))?;
        if editor::step_count(&entry.blocks) > MAX_EDITOR_STEPS {
            return Err(format!("At most {MAX_EDITOR_STEPS} steps in a workout."));
        }
        let check = Workout {
            id: WorkoutId::from_u128(0),
            name: String::new(),
            blocks: entry.blocks,
        };
        check.validate().map_err(|e| sentence(&format!("{e}")))?;
        Ok(check.blocks)
    }

    /// The paste field changed: an empty field is no error.
    pub fn paste_edited(&mut self, text: &str) {
        self.paste_error = if text.trim().is_empty() {
            String::new()
        } else {
            Self::parse_paste(text).err().unwrap_or_default()
        };
    }

    /// Applies pasted shorthand: replaces a saved workout's steps (name kept); on a template a
    /// new saved workout "Pasted workout" is made and selected. Empty text does nothing.
    pub fn paste_apply(&mut self, text: &str) -> bool {
        if text.trim().is_empty() {
            self.paste_error.clear();
            return false;
        }
        let blocks = match Self::parse_paste(text) {
            Ok(blocks) => blocks,
            Err(error) => {
                self.paste_error = error;
                return false;
            }
        };
        self.paste_error.clear();
        self.edit_error = None;
        match self.editable() {
            Some(current) => *current = blocks,
            None => self.add_saved("Pasted workout", blocks),
        }
        true
    }
}

/// "expected '@' at position 6" as "Expected '@' at position 6."
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        format!("{}{}.", first.to_uppercase(), chars.as_str())
    })
}

/// The shorthand of a workout's blocks.
#[must_use]
pub fn shorthand(workout: &Workout) -> String {
    QuickEntry {
        blocks: workout.blocks.clone(),
    }
    .to_string()
}

/// The editor's target mode of a target.
#[must_use]
pub const fn target_mode(target: Target) -> TargetMode {
    match target {
        Target::Pace(_) => TargetMode::Pace,
        Target::Speed(_) => TargetMode::Speed,
        Target::Keep => TargetMode::Keep,
        Target::Named(_) => TargetMode::Named,
    }
}

/// The view kind of a step kind.
#[must_use]
pub const fn step_kind(kind: StepKind) -> view::StepKind {
    match kind {
        StepKind::Warmup => view::StepKind::Warmup,
        StepKind::Work => view::StepKind::Work,
        StepKind::Recover => view::StepKind::Recover,
        StepKind::Cooldown => view::StepKind::Cooldown,
        StepKind::Other => view::StepKind::Other,
    }
}

/// The view end of a step end.
#[must_use]
pub const fn step_end(end: StepEnd) -> view::StepEnd {
    match end {
        StepEnd::Time(_) => view::StepEnd::Time,
        StepEnd::Distance(_) => view::StepEnd::Distance,
        StepEnd::Open => view::StepEnd::Open,
    }
}

/// The belt speed a target becomes, 0 when it keeps the speed or cannot be resolved.
#[must_use]
pub fn target_speed(target: Target, offset: TodayOffset, increment: Speed) -> u16 {
    resolve(target, &PaceTable::new(), offset, increment)
        .speed()
        .map_or(0, Speed::centi_kmh)
}

/// Figures of a workout for the list and the start sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Figures {
    /// Planned time; `None` when a step ends by distance or is open.
    pub duration: Option<Duration>,
    /// Planned distance in metres; `None` when it cannot be worked out.
    pub distance_m: Option<u64>,
    /// Highest belt speed, 0.01 km/h.
    pub peak_speed: u16,
    /// Highest incline, 0.1 %.
    pub peak_incline: i16,
}

impl Figures {
    /// Whether a target lies above the caps.
    #[must_use]
    pub fn over(&self, caps: &UserCaps) -> bool {
        self.peak_speed > caps.max_speed().centi_kmh()
            || self.peak_incline > caps.max_incline().deci_percent()
    }
}

/// Works out the figures of `plan` (first [`MAX_STEPS`] steps).
#[must_use]
pub fn figures(plan: &Plan, offset: TodayOffset, increment: Speed) -> Figures {
    let mut duration = Some(Duration::ZERO);
    let mut distance = Some(0_u64);
    let mut peak_speed = 0;
    let mut peak_incline = i16::MIN;
    for planned in plan.steps().take(MAX_STEPS) {
        let step = planned.step;
        let speed = target_speed(step.target, offset, increment);
        peak_speed = peak_speed.max(speed);
        peak_incline = peak_incline.max(step.incline.map_or(0, Incline::deci_percent));
        // Metres per second times 100 * 3.6: speed in 0.01 km/h over 360 gives m/s.
        match step.end {
            StepEnd::Time(time) => {
                duration = duration.map(|d| d.saturating_add(time));
                let metres =
                    u64::try_from(u128::from(speed).saturating_mul(time.as_millis()) / 360_000)
                        .unwrap_or(u64::MAX);
                distance = if speed == 0 {
                    None
                } else {
                    distance.map(|d| d.saturating_add(metres))
                };
            }
            StepEnd::Distance(d) => {
                duration = None;
                distance = distance.map(|total| total.saturating_add(u64::from(d.metres())));
            }
            StepEnd::Open => {
                duration = None;
                distance = None;
            }
        }
    }
    Figures {
        duration,
        distance_m: distance,
        peak_speed,
        peak_incline: peak_incline.max(0),
    }
}

/// The list entry of a workout.
#[must_use]
pub fn summary(entry: Entry<'_>, caps: &UserCaps, increment: Speed) -> WorkoutSummary {
    let plan = Plan::new(entry.workout);
    let figures = figures(&plan, TodayOffset::NONE, increment);
    WorkoutSummary {
        id: entry.key.to_owned(),
        name: entry.workout.name.clone(),
        builtin: entry.builtin,
        duration_s: figures.duration.map_or(0, view::secs),
        distance_m: figures.distance_m.map_or(0, int),
        peak_speed: int(figures.peak_speed),
        peak_incline: int(figures.peak_incline),
        over_cap: figures.over(caps),
        profile: profile(entry.workout, increment),
    }
}

/// Chart width of an open step, in nominal seconds: it has no planned length.
pub const OPEN_WEIGHT_S: u64 = 60;

/// Estimated seconds of a step at `speed` (0.01 km/h). Distance steps run at `speed`, or at the
/// speed kept from the step before when they keep it; without any speed, and for open steps,
/// the nominal [`OPEN_WEIGHT_S`].
fn estimated_secs(end: StepEnd, speed: u16) -> u64 {
    match end {
        StepEnd::Time(time) => time.as_secs(),
        // Metres over m/s, where m/s = speed / 360; rounded to the nearest second.
        StepEnd::Distance(d) if speed > 0 => {
            (u64::from(d.metres()) * 360 + u64::from(speed) / 2) / u64::from(speed)
        }
        StepEnd::Distance(_) | StepEnd::Open => OPEN_WEIGHT_S,
    }
}

/// The bars of the profile chart: the expanded plan (repeat groups unrolled, *skip last
/// recovery* applied, cut at [`MAX_STEPS`]), each bar weighted by its estimated seconds, placed
/// at the sum of the weights before it, and pointing back at its editor row (see
/// [`editor::rows`]: a repeat group is a header row followed by its steps). The first bar of a
/// repeat group carries the round count and the weight of the group's bars, for one "×N" bracket.
/// The bars of a repeat group share `block` = the group's workout block index plus one (so
/// `EditorRow.block + 1`); 0 marks a bar outside any repeat.
#[must_use]
pub fn profile(workout: &Workout, increment: Speed) -> Vec<ProfileBar> {
    let mut bars: Vec<ProfileBar> = Vec::new();
    let mut start = 0_u64;
    let mut row = 0_usize;
    // Speed the belt runs into a step that keeps the speed (for distance estimates only).
    let mut carried = 0_u16;
    let mut push = |bars: &mut Vec<ProfileBar>, step: &Step, row: usize, block: i32| {
        let speed = target_speed(step.target, TodayOffset::NONE, increment);
        if speed > 0 {
            carried = speed;
        }
        let weight = estimated_secs(step.end, carried);
        bars.push(ProfileBar {
            weight: int(weight),
            start: int(start),
            speed: int(speed),
            incline: step.incline.map_or(0, |i| i32::from(i.deci_percent())),
            keeps_incline: step.incline.is_none(),
            kind: step_kind(step.kind),
            open: step.end == StepEnd::Open,
            row: int(row),
            block,
            rounds: 0,
            group_weight: 0,
        });
        start = start.saturating_add(weight);
    };
    'blocks: for (index, block) in workout.blocks.iter().enumerate() {
        match block {
            Block::Step(step) => {
                if bars.len() >= MAX_STEPS {
                    break;
                }
                push(&mut bars, step, row, 0);
                row += 1;
            }
            Block::Repeat(repeat) => {
                // Workout block index plus one, as `EditorRow.block + 1`.
                let group = int(index).saturating_add(1);
                let header = row;
                row += 1 + repeat.steps.len();
                let first = bars.len();
                let rounds = repeat.count.get();
                let drops = repeat.skip_last_recovery
                    && repeat
                        .steps
                        .last()
                        .is_some_and(|s| s.kind == StepKind::Recover);
                'rounds: for round in 1..=rounds {
                    for (i, step) in repeat.steps.iter().enumerate() {
                        if round == rounds && drops && i + 1 == repeat.steps.len() {
                            break;
                        }
                        if bars.len() >= MAX_STEPS {
                            break 'rounds;
                        }
                        push(&mut bars, step, header + 1 + i, group);
                    }
                }
                let group_weight = bars[first..]
                    .iter()
                    .map(|b| i64::from(b.weight))
                    .sum::<i64>();
                if let Some(bar) = bars.get_mut(first) {
                    bar.rounds = i32::from(rounds);
                    bar.group_weight = int(group_weight);
                }
                if bars.len() >= MAX_STEPS {
                    break 'blocks;
                }
            }
        }
    }
    bars
}

/// The core kind of a view step kind.
#[must_use]
pub const fn core_step_kind(kind: view::StepKind) -> StepKind {
    match kind {
        view::StepKind::Warmup => StepKind::Warmup,
        view::StepKind::Work => StepKind::Work,
        view::StepKind::Recover => StepKind::Recover,
        view::StepKind::Cooldown => StepKind::Cooldown,
        view::StepKind::Other => StepKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use fennecpace_core::units::Distance;
    use fennecpace_core::workout::model::Repeat;

    use super::*;

    fn step(kind: StepKind, end: StepEnd, kmh_centi: u16, incline: Option<i16>) -> Step {
        let target = if kmh_centi == 0 {
            Target::Keep
        } else {
            Target::Speed(Speed::from_centi_kmh(kmh_centi))
        };
        let mut s = Step::new(kind, end, target);
        s.incline = incline.map(Incline::from_deci_percent);
        s
    }

    fn secs(s: u64) -> StepEnd {
        StepEnd::Time(Duration::from_secs(s))
    }

    fn metres(m: u32) -> StepEnd {
        StepEnd::Distance(Distance::from_metres(m))
    }

    fn workout(blocks: Vec<Block>) -> Workout {
        Workout {
            id: WorkoutId::from_u128(FIRST_SAVED_ID),
            name: "Test".to_owned(),
            blocks,
        }
    }

    fn repeat(count: u16, steps: Vec<Step>, skip: bool) -> Block {
        Block::Repeat(Repeat {
            count: NonZeroU16::new(count).unwrap_or(NonZeroU16::MIN),
            steps,
            skip_last_recovery: skip,
        })
    }

    fn bars(blocks: Vec<Block>) -> Vec<ProfileBar> {
        profile(&workout(blocks), PREVIEW_INCREMENT)
    }

    #[test]
    fn time_step_weighs_its_seconds_and_carries_speed_and_incline() {
        let b = bars(vec![Block::Step(step(
            StepKind::Work,
            secs(90),
            1200,
            Some(25),
        ))]);
        assert_eq!(b.len(), 1);
        let bar = &b[0];
        assert_eq!((bar.weight, bar.start, bar.speed), (90, 0, 1200));
        assert_eq!((bar.incline, bar.keeps_incline), (25, false));
        assert_eq!((bar.open, bar.row, bar.block, bar.rounds), (false, 0, 0, 0));
        assert_eq!(bar.kind, view::StepKind::Work);
    }

    #[test]
    fn step_without_incline_keeps_it() {
        let b = bars(vec![Block::Step(step(
            StepKind::Work,
            secs(60),
            1000,
            None,
        ))]);
        assert_eq!((b[0].incline, b[0].keeps_incline), (0, true));
    }

    #[test]
    fn distance_step_weighs_its_time_at_the_target_speed() {
        // 1 km at 12.00 km/h: 300 s. 400 m at 9.00 km/h: 160 s.
        let b = bars(vec![
            Block::Step(step(StepKind::Work, metres(1000), 1200, None)),
            Block::Step(step(StepKind::Recover, metres(400), 900, None)),
        ]);
        assert_eq!((b[0].weight, b[1].weight), (300, 160));
        assert_eq!(b[1].start, 300);
    }

    #[test]
    fn distance_step_that_keeps_the_speed_uses_the_speed_before() {
        let b = bars(vec![
            Block::Step(step(StepKind::Work, secs(60), 1200, None)),
            Block::Step(step(StepKind::Work, metres(1000), 0, None)),
        ]);
        assert_eq!((b[1].speed, b[1].weight), (0, 300));
    }

    #[test]
    fn distance_step_without_any_speed_gets_the_nominal_width() {
        let b = bars(vec![Block::Step(step(
            StepKind::Work,
            metres(1000),
            0,
            None,
        ))]);
        assert_eq!(b[0].weight, int(OPEN_WEIGHT_S));
        assert!(!b[0].open);
    }

    #[test]
    fn open_step_gets_the_nominal_width_and_is_flagged() {
        let b = bars(vec![Block::Step(step(
            StepKind::Cooldown,
            StepEnd::Open,
            800,
            None,
        ))]);
        assert_eq!((b[0].weight, b[0].open), (int(OPEN_WEIGHT_S), true));
    }

    #[test]
    fn repeat_expands_skips_the_last_recovery_and_points_at_its_rows() {
        // Rows: 0 warm-up, 1 repeat header, 2 work, 3 recover, 4 cool-down.
        let b = bars(vec![
            Block::Step(step(StepKind::Warmup, secs(600), 1000, None)),
            repeat(
                3,
                vec![
                    step(StepKind::Work, secs(40), 1600, Some(10)),
                    step(StepKind::Recover, secs(180), 900, None),
                ],
                true,
            ),
            Block::Step(step(StepKind::Cooldown, secs(300), 900, None)),
        ]);
        let rows: Vec<i32> = b.iter().map(|x| x.row).collect();
        assert_eq!(rows, [0, 2, 3, 2, 3, 2, 4]);
        let blocks: Vec<i32> = b.iter().map(|x| x.block).collect();
        // Block 1 of the workout: `EditorRow.block + 1`.
        assert_eq!(blocks, [0, 2, 2, 2, 2, 2, 0]);
        // One bracket: on the first bar of the group only.
        let rounds: Vec<i32> = b.iter().map(|x| x.rounds).collect();
        assert_eq!(rounds, [0, 3, 0, 0, 0, 0, 0]);
        assert_eq!(b[1].group_weight, 3 * 40 + 2 * 180);
        assert_eq!(b[6].start, 600 + 3 * 40 + 2 * 180);
        // Same count as the plan a run follows.
        let w = workout(vec![repeat(
            3,
            vec![
                step(StepKind::Work, secs(40), 1600, None),
                step(StepKind::Recover, secs(180), 900, None),
            ],
            true,
        )]);
        assert_eq!(
            profile(&w, PREVIEW_INCREMENT).len(),
            Plan::new(&w).steps().count()
        );
    }

    #[test]
    fn repeat_without_skip_keeps_the_last_recovery() {
        let b = bars(vec![repeat(
            2,
            vec![
                step(StepKind::Work, secs(40), 1600, None),
                step(StepKind::Recover, secs(180), 900, None),
            ],
            false,
        )]);
        assert_eq!(b.len(), 4);
    }

    #[test]
    fn second_repeat_group_gets_the_next_block_number() {
        let b = bars(vec![
            repeat(1, vec![step(StepKind::Work, secs(10), 1000, None)], false),
            repeat(2, vec![step(StepKind::Work, secs(10), 1000, None)], false),
        ]);
        let blocks: Vec<i32> = b.iter().map(|x| x.block).collect();
        assert_eq!(blocks, [1, 2, 2]);
        let rows: Vec<i32> = b.iter().map(|x| x.row).collect();
        assert_eq!(rows, [1, 3, 3]);
    }

    #[test]
    fn zero_length_steps_weigh_nothing() {
        let b = bars(vec![
            Block::Step(step(StepKind::Work, secs(0), 1000, None)),
            Block::Step(step(StepKind::Work, metres(0), 1000, None)),
            Block::Step(step(StepKind::Work, secs(30), 1000, None)),
        ]);
        let weights: Vec<i32> = b.iter().map(|x| x.weight).collect();
        assert_eq!(weights, [0, 0, 30]);
        assert_eq!(b[2].start, 0);
    }

    #[test]
    fn empty_workout_has_no_bars() {
        assert!(bars(Vec::new()).is_empty());
    }

    #[test]
    fn huge_values_saturate_instead_of_wrapping() {
        let b = bars(vec![
            // Longest distance at the slowest grid speed (0.1 km/h).
            Block::Step(step(StepKind::Work, metres(u32::MAX), 10, None)),
            Block::Step(step(StepKind::Work, secs(u64::MAX), 1000, None)),
            Block::Step(step(StepKind::Work, secs(1), 1000, None)),
        ]);
        assert_eq!(b[0].speed, 10);
        assert_eq!(b[0].weight, i32::MAX);
        assert_eq!(b[1].weight, i32::MAX);
        assert_eq!(b[2].start, i32::MAX);
    }

    #[test]
    fn largest_repeat_is_cut_at_max_steps_with_a_bracket_over_the_cut_bars() {
        let b = bars(vec![repeat(
            u16::MAX,
            vec![step(StepKind::Work, secs(10), 1000, None)],
            false,
        )]);
        assert_eq!(b.len(), MAX_STEPS);
        assert_eq!(b[0].rounds, i32::from(u16::MAX));
        assert_eq!(b[0].group_weight, int(MAX_STEPS * 10));
    }

    #[test]
    fn over_cap_flag_still_compares_the_peak_with_the_caps() {
        let w = workout(vec![
            Block::Step(step(StepKind::Warmup, metres(1000), 1000, Some(20))),
            Block::Step(step(StepKind::Work, secs(60), 1300, None)),
        ]);
        let entry = Entry {
            key: "k",
            workout: &w,
            builtin: false,
        };
        let caps =
            |kmh: u16| UserCaps::new(Speed::from_centi_kmh(kmh), Incline::from_deci_percent(100));
        let over = summary(entry, &caps(1200), PREVIEW_INCREMENT);
        assert!(over.over_cap);
        assert_eq!((over.peak_speed, over.peak_incline), (1300, 20));
        assert!(!summary(entry, &caps(1300), PREVIEW_INCREMENT).over_cap);
    }
}
