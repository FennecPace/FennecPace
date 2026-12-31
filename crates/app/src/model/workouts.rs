//! The workout list: the user's saved workouts, then (only while the user has asked for them
//! with "From template") the built-in templates; the selection, names, delete with undo, the
//! editor's edits and the shorthand paste field.
//!
//! A fresh install lists nothing: the templates are hidden until shown. Templates are
//! read-only: every edit of one is ignored; Duplicate makes an editable copy.
//!
//! Editing works on a draft: the first edit of a saved workout copies it, and New, Duplicate and
//! a paste onto a template or onto nothing make a new draft that is listed after the saved
//! workouts but is not one of them. The saved workouts change only on [`Catalogue::save`] (once
//! the store confirms the write, [`Catalogue::write_done`]), on delete and on undo. Whatever
//! leaves a changed draft (another selection, New, Duplicate, the templates, undo, Back, another
//! page, Start) is held as a [`Leave`] and asks the user first: save, discard or keep editing.
//! Methods that change the saved workouts themselves (delete, undo) return `true`; the caller
//! then stores them. Closing or killing the app drops a draft: it is never written.

use std::collections::HashSet;
use std::num::NonZeroU16;
use std::time::Duration;

use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::model::{
    Block, Repeat, Step, StepEnd, StepKind, StepRef, Target, Workout, WorkoutId,
};
use fennecpace_core::workout::plan::Plan;
use fennecpace_core::workout::quick::QuickEntry;
use fennecpace_core::workout::route::STRETCH_M;
use fennecpace_core::workout::target::{PaceTable, TodayOffset, resolve};
use fennecpace_core::workout::templates::{Template, library};
use fennecpace_core::workout::zones::ZoneRef;

use crate::ext::StrExt as _;
use crate::ids::guid;
use crate::persist::merge::copy_name;

use super::editor::{self, MAX_EDITOR_STEPS};
use super::fields::{self, MAX_NAME_CHARS};
use super::pace_zones::{set_walking_speed, set_zone_speeds};
use super::toasts::UNDO_LIFETIME;
use super::typed;
use super::types::Units;
use super::view::{self, EditorField, ProfileBar, TargetMode, WorkoutSummary, int};
use super::workout_share::{free_name, name_key};

/// Most steps of an expanded plan that are looked at for summaries and shown in lists. A repeat
/// count can reach 65535, so the expanded list is cut here; runs are not affected.
pub const MAX_STEPS: usize = 1000;

/// Speed grid used for previews while no machine is connected (0.1 km/h).
pub const PREVIEW_INCREMENT: Speed = Speed::from_centi_kmh(10);

/// Behind the name of a workout that was changed on two devices: the older version.
pub const OTHER_DEVICE: &str = " (other device)";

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
    /// The heading a template is listed under ("Intervals", "Hills", ...); "" for a workout
    /// of the user's own.
    pub group: &'a str,
    /// A template's session in one line; "" for a workout of the user's own.
    pub description: &'a str,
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
    /// How long ago; the undo ends at [`UNDO_LIFETIME`].
    age: Duration,
}

/// The workout being edited: a copy of the saved workout at `index`, or (`new`) a workout that
/// is not saved yet, listed at `index == saved.len()`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Draft {
    index: usize,
    new: bool,
    /// UI key of the workout ([`id_key`]).
    key: String,
    workout: Workout,
}

/// Something that leaves the workout being edited. Indices as in the list when it was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    /// Select another entry.
    Select(i32),
    /// Make a new workout.
    NewWorkout,
    /// Copy an entry as a new workout.
    Duplicate(i32),
    /// List the templates (selects the first).
    ShowTemplates,
    /// Bring back the workout deleted last (selects it).
    UndoDelete,
    /// Phone: back to the list.
    Back,
    /// Another page of the app.
    Page(view::Page),
    /// Start the selected workout.
    Start,
}

/// The question a held [`Leave`] asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeavePrompt {
    /// Nothing asked.
    #[default]
    None,
    /// "Save your changes?": Save, Discard, Keep editing.
    Leave,
    /// Start with unsaved changes: Save and start, Keep editing.
    Start,
}

/// A save of the draft sent to the store and not confirmed yet.
#[derive(Debug, Clone)]
struct Saving {
    /// The draft as written.
    draft: Draft,
    /// Writes sent before this one and not confirmed yet.
    ahead: u32,
    /// What to do once it is stored.
    then: Option<Leave>,
}

/// Shown when the store refuses the save; the draft is kept.
pub const SAVE_FAILED: &str = "Not saved: ";

/// The list, the selection and the editor state. See the [module documentation](self).
#[derive(Debug, Clone)]
pub struct Catalogue {
    saved: Vec<Workout>,
    /// Keys of `saved`, kept in step with it.
    saved_keys: Vec<String>,
    templates: Vec<Template>,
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
    /// The workout being edited; `None` while the selection is as saved.
    draft: Option<Draft>,
    /// A leave waiting for the user's answer.
    held: Option<Leave>,
    /// The draft's save, waiting for the store.
    saving: Option<Saving>,
    /// Writes of the saved workouts sent and not confirmed yet.
    writes_in_flight: u32,
    /// Why the last save failed, "" when it did not.
    save_error: String,
}

impl Default for Catalogue {
    fn default() -> Self {
        Self::new()
    }
}

impl Catalogue {
    /// No saved workouts and the built-in templates, hidden.
    #[must_use]
    pub fn new() -> Self {
        Self {
            saved: Vec::new(),
            saved_keys: Vec::new(),
            templates: library(),
            templates_shown: false,
            selected: 0,
            name_error: String::new(),
            paste_error: String::new(),
            edit_error: None,
            deleted: None,
            draft: None,
            held: None,
            saving: None,
            writes_in_flight: 0,
            save_error: String::new(),
        }
    }

    /// The same list with these saved workouts in front of the templates; the first is
    /// selected (nothing when there are none).
    #[must_use]
    pub fn with_saved(mut self, saved: Vec<Workout>) -> Self {
        self.saved = saved;
        self.rekey();
        self.selected = 0;
        self
    }

    /// Writes each zone's current speed into every step that asks for it, and the `walking`
    /// speed into every step without a target: in the saved
    /// workouts, the templates, the draft, a save under way and the workout an undo would
    /// bring back. `speed_of` is the zone table; a zone it does not know (an own zone that was
    /// deleted) leaves the step at the speed it has. Changes no structure, so a draft is
    /// exactly as changed or unchanged as before.
    pub fn apply_zones(&mut self, speed_of: impl Fn(ZoneRef) -> Option<Speed>, walking: Speed) {
        let apply = |workout: &mut Workout| {
            set_zone_speeds(workout.steps_mut(), &speed_of);
            set_walking_speed(workout.steps_mut(), walking);
        };
        self.saved.iter_mut().for_each(apply);
        self.templates
            .iter_mut()
            .for_each(|t| apply(&mut t.workout));
        if let Some(draft) = &mut self.draft {
            apply(&mut draft.workout);
        }
        if let Some(saving) = &mut self.saving {
            apply(&mut saving.draft.workout);
        }
        if let Some(deleted) = &mut self.deleted {
            apply(&mut deleted.workout);
        }
    }

    /// Whether a saved workout has a step that asks for `zone`.
    #[must_use]
    pub fn saved_uses(&self, zone: ZoneRef) -> bool {
        self.saved.iter().any(|workout| {
            workout.steps().iter().any(
                |step| matches!(step.target, Target::Zone { zone: asked, .. } if asked == zone),
            )
        })
    }

    fn rekey(&mut self) {
        self.saved_keys = self.saved.iter().map(|w| id_key(w.id)).collect();
    }

    /// The saved workouts, in list order.
    #[must_use]
    pub fn saved(&self) -> &[Workout] {
        &self.saved
    }

    /// Number of entries: the saved workouts, a new draft, plus the templates while they are
    /// shown.
    #[must_use]
    pub fn len(&self) -> usize {
        self.saved.len() + self.new_count() + self.shown_templates().len()
    }

    /// 1 while a new (never saved) workout is being edited, else 0.
    fn new_count(&self) -> usize {
        usize::from(self.draft.as_ref().is_some_and(|d| d.new))
    }

    /// The draft differs from the saved workout, or is a new one: leaving asks first.
    #[must_use]
    pub fn dirty(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|d| d.new || self.saved.get(d.index) != Some(&d.workout))
    }

    /// The selected entry is a new workout that was never saved.
    #[must_use]
    pub fn selected_is_new(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|d| d.new && d.index == self.selected)
    }

    /// Save is possible: there are unsaved changes, the draft is a valid workout, and no save
    /// is waiting for the store. A workout above the caps can be saved and started (its steps run held at the caps).
    #[must_use]
    pub fn can_save(&self) -> bool {
        self.saving.is_none()
            && self.dirty()
            && self
                .draft
                .as_ref()
                .is_some_and(|d| d.workout.validate().is_ok())
    }

    /// A save is waiting for the store.
    #[must_use]
    pub const fn saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Why the last save failed, "" when it did not.
    #[must_use]
    pub fn save_error(&self) -> &str {
        &self.save_error
    }

    /// The question waiting for the user, if any.
    #[must_use]
    pub const fn prompt(&self) -> LeavePrompt {
        match self.held {
            None => LeavePrompt::None,
            Some(Leave::Start) => LeavePrompt::Start,
            Some(_) => LeavePrompt::Leave,
        }
    }

    /// The user wants to leave the workout being edited. Without unsaved changes the leave is
    /// returned to be done now (an unchanged copy is dropped); with changes it is held and
    /// [`Self::prompt`] asks. Selecting the entry already selected leaves nothing.
    pub fn leave(&mut self, leave: Leave) -> Option<Leave> {
        let stays =
            matches!(leave, Leave::Select(i) if usize::try_from(i).ok() == Some(self.selected));
        if stays || !self.dirty() {
            if !stays {
                self.draft = None;
            }
            self.held = None;
            return Some(leave);
        }
        self.held = Some(leave);
        None
    }

    /// "Keep editing": the held leave is dropped, the draft stays.
    pub fn keep_editing(&mut self) {
        self.held = None;
    }

    /// "Discard": the draft goes (a new workout disappears from the list) and the held leave
    /// is returned to be done now, its index adjusted to the list without the new workout.
    pub fn discard(&mut self) -> Option<Leave> {
        let held = self.held.take();
        let Some(draft) = self.draft.take() else {
            return held;
        };
        self.save_error.clear();
        self.name_error.clear();
        self.edit_error = None;
        if !draft.new {
            return held;
        }
        // The new workout sat at `saved.len()`: later entries move up by one.
        let gone = draft.index;
        if self.selected >= gone {
            self.selected = if self.selected > gone {
                self.selected - 1
            } else {
                gone.saturating_sub(1)
            };
        }
        let shift = |i: i32| match usize::try_from(i) {
            Ok(at) if at > gone => i - 1,
            _ => i,
        };
        held.map(|leave| match leave {
            Leave::Select(i) => Leave::Select(shift(i)),
            Leave::Duplicate(i) => Leave::Duplicate(shift(i)),
            other => other,
        })
    }

    /// "Save" (also from the prompt): the saved workouts with the draft in place, to be
    /// written; `None` when [`Self::can_save`] is false. The draft stays the draft until
    /// [`Self::write_done`] confirms the write; the held leave waits for it too.
    pub fn save(&mut self) -> Option<Vec<Workout>> {
        if !self.can_save() {
            return None;
        }
        let draft = self.draft.clone()?;
        let mut list = self.saved.clone();
        if draft.new {
            list.push(draft.workout.clone());
        } else if let Some(slot) = list.get_mut(draft.index) {
            slot.clone_from(&draft.workout);
        }
        self.save_error.clear();
        self.saving = Some(Saving {
            draft,
            ahead: self.writes_in_flight,
            then: self.held.take(),
        });
        self.note_write();
        Some(list)
    }

    /// A write of the saved workouts was sent to the store.
    pub const fn note_write(&mut self) {
        self.writes_in_flight = self.writes_in_flight.saturating_add(1);
    }

    /// Every write sent was confirmed.
    #[must_use]
    pub const fn written(&self) -> bool {
        self.writes_in_flight == 0
    }

    /// Nothing is being written and no question is open: the list can be replaced
    /// ([`Self::synced`]).
    #[must_use]
    pub const fn settled(&self) -> bool {
        self.written() && self.saving.is_none() && self.held.is_none()
    }

    /// Whether the store's next answer is about the save of the draft.
    #[must_use]
    pub fn answers_draft(&self) -> bool {
        self.saving.as_ref().is_some_and(|saving| saving.ahead == 0)
    }

    /// The store answered the oldest write sent. When that was the draft's save: on success
    /// the draft becomes the saved workout and the held leave is returned to be done now; on
    /// failure the draft stays, the leave is dropped and [`Self::save_error`] says why.
    pub fn write_done(&mut self, result: Result<(), String>) -> Option<Leave> {
        self.writes_in_flight = self.writes_in_flight.saturating_sub(1);
        let saving = self.saving.as_mut()?;
        if saving.ahead > 0 {
            saving.ahead -= 1;
            return None;
        }
        let Saving { draft, then, .. } = self.saving.take()?;
        if let Err(error) = result {
            self.save_error = format!("{SAVE_FAILED}{error}");
            return None;
        }
        if draft.new {
            self.saved.push(draft.workout.clone());
        } else if let Some(slot) = self.saved.get_mut(draft.index) {
            slot.clone_from(&draft.workout);
        }
        self.rekey();
        if self
            .draft
            .as_ref()
            .is_some_and(|current| current.workout == draft.workout)
        {
            self.draft = None;
        } else if let Some(current) = &mut self.draft {
            current.new = false;
        }
        then
    }

    fn shown_templates(&self) -> &[Template] {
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
        let first_template = self.saved.len() + self.new_count();
        if on {
            self.draft = self.draft.take().filter(|d| d.new);
            self.select_index(first_template);
        } else if self.selected >= first_template {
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
        let draft = self.draft.as_ref().filter(|d| d.index == index);
        if let Some(d) = draft {
            return Some(Entry {
                key: &d.key,
                workout: &d.workout,
                builtin: false,
                group: "",
                description: "",
            });
        }
        if let Some(workout) = self.saved.get(index) {
            return Some(Entry {
                key: self.saved_keys.get(index).map_or("", String::as_str),
                workout,
                builtin: false,
                group: "",
                description: "",
            });
        }
        let first_template = self.saved.len() + self.new_count();
        let template = self
            .shown_templates()
            .get(index.checked_sub(first_template)?)?;
        Some(Entry {
            key: template.key,
            workout: &template.workout,
            builtin: true,
            group: template.group.name(),
            description: template.description,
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
    /// Called once the draft is resolved ([`Self::leave`]): an unchanged copy of another entry
    /// is dropped.
    pub fn select(&mut self, index: i32) {
        if let Some(index) = Self::index(index, self.len()) {
            if index != self.selected && !self.draft.as_ref().is_some_and(|d| d.new) {
                self.draft = None;
            }
            self.select_index(index);
        }
    }

    fn select_index(&mut self, index: usize) {
        self.selected = index;
        self.name_error.clear();
        self.paste_error.clear();
        self.save_error.clear();
        self.edit_error = None;
    }

    /// `base` cut to [`MAX_NAME_CHARS`], or the first free `base #2`, `base #3`, ...: the rule
    /// of the import ([`free_name`]).
    fn unique_name(&self, base: &str) -> String {
        let taken: HashSet<String> = self.entries().map(|e| name_key(&e.workout.name)).collect();
        free_name(&fields::cut(base, MAX_NAME_CHARS), &|name| {
            taken.contains(&name_key(name))
        })
    }

    /// A new workout (a draft, not saved) after the saved ones, selected. The templates are
    /// hidden again: the new workout is what the user works on now. Called once the draft is
    /// resolved; an unchanged copy is replaced.
    fn add_new(&mut self, name: &str, blocks: Vec<Block>) {
        self.templates_shown = false;
        let id = WorkoutId::from_u128(guid());
        let name = self.unique_name(name);
        let index = self.saved.len();
        self.draft = Some(Draft {
            index,
            new: true,
            key: id_key(id),
            workout: Workout { id, name, blocks },
        });
        self.select_index(index);
    }

    /// A new workout "New workout" with one step (Work, 5:00, keep), selected, not saved.
    pub fn new_workout(&mut self) {
        self.add_new("New workout", vec![Block::Step(editor::default_step())]);
    }

    /// Adds imported workouts after the saved ones, each with a new id, exactly as given; the
    /// caller then stores them. No saved workout, draft or selection is changed: a new draft
    /// and the templates move down by the number added. With nothing selected the first added
    /// one is selected.
    pub fn add_imported(&mut self, list: Vec<(String, Vec<Block>)>) -> usize {
        let added = list.len();
        if added == 0 {
            return 0;
        }
        let had_selection = self.selected < self.len();
        let old = self.saved.len();
        for (name, blocks) in list {
            let id = WorkoutId::from_u128(guid());
            self.saved.push(Workout { id, name, blocks });
        }
        self.rekey();
        if let Some(draft) = self.draft.as_mut().filter(|d| d.new) {
            draft.index += added;
        }
        if !had_selection {
            self.select_index(old);
        } else if self.selected >= old {
            self.selected += added;
        }
        added
    }

    /// The workout of the last delete.
    #[must_use]
    pub fn last_deleted(&self) -> Option<WorkoutId> {
        self.deleted.as_ref().map(|deleted| deleted.workout.id)
    }

    /// Replaces the saved workouts by `list`, what a sync made of them; `renamed`: ids that
    /// became others. The selection stays on its workout. Unsaved changes stay too: of a
    /// workout that is gone, as a new one; of one that was changed on another device, as a new
    /// one under a name of its own ([`OTHER_DEVICE`]), so that neither version is lost. Not
    /// while a save is written.
    pub fn synced(&mut self, list: Vec<Workout>, renamed: &[(WorkoutId, WorkoutId)]) {
        let now_called = |id: WorkoutId| {
            renamed
                .iter()
                .find(|(from, _)| *from == id)
                .map_or(id, |(_, to)| *to)
        };
        let old = std::mem::replace(&mut self.saved, list);
        self.rekey();
        let place = |saved: &[Workout], id| saved.iter().position(|w| w.id == id);
        let selected_new = self.selected_is_new();
        let selected_saved = old.get(self.selected).map(|w| now_called(w.id));
        let first_template = old.len() + self.new_count();
        let template = self.selected.checked_sub(first_template);
        let had_selection = selected_saved.is_some() || selected_new || template.is_some();

        if let Some(mut draft) = self.draft.take() {
            if draft.new {
                draft.index = self.saved.len();
                self.draft = Some(draft);
            } else {
                let before = old.get(draft.index);
                let dirty = before != Some(&draft.workout);
                draft.workout.id = now_called(draft.workout.id);
                let after = place(&self.saved, draft.workout.id);
                let same = after
                    .and_then(|at| self.saved.get(at))
                    .zip(before)
                    .is_some_and(|(after, before)| {
                        after.name == before.name && after.blocks == before.blocks
                    });
                match after {
                    Some(at) if same => {
                        draft.index = at;
                        draft.key = id_key(draft.workout.id);
                        self.draft = dirty.then_some(draft);
                    }
                    _ if dirty => {
                        draft.new = true;
                        draft.index = self.saved.len();
                        draft.workout.id = WorkoutId::from_u128(guid());
                        draft.key = id_key(draft.workout.id);
                        if after.is_some() {
                            draft.workout.name = copy_name(&draft.workout.name, OTHER_DEVICE);
                        }
                        self.draft = Some(draft);
                    }
                    _ => {}
                }
            }
        }
        let new_draft = self.draft.as_ref().is_some_and(|d| d.new);
        let last = self.saved.len().saturating_sub(1);
        self.selected = match (selected_saved, template) {
            // The workout with the unsaved changes was the one selected.
            _ if new_draft && (selected_new || selected_saved.is_some()) => self.saved.len(),
            (Some(id), _) => place(&self.saved, id).unwrap_or(self.selected.min(last)),
            (None, Some(at)) if self.templates_shown => self.saved.len() + self.new_count() + at,
            _ => 0,
        };
        if !had_selection {
            self.selected = 0;
        }
        if self.draft.is_none() {
            // What they were about is gone or as it was saved.
            self.name_error.clear();
            self.paste_error.clear();
            self.save_error.clear();
            self.edit_error = None;
        }
        if self
            .deleted
            .as_ref()
            .is_some_and(|d| place(&self.saved, d.workout.id).is_some())
        {
            self.deleted = None;
        }
    }

    /// A copy of any entry, selected and not saved: a saved workout as "<name> copy", a
    /// template under its own name.
    pub fn duplicate(&mut self, index: i32) {
        let Some(entry) = Self::index(index, self.len()).and_then(|i| self.entry(i)) else {
            return;
        };
        let name = if entry.builtin {
            entry.workout.name.clone()
        } else {
            format!("{} copy", entry.workout.name)
        };
        let blocks = entry.workout.blocks.clone();
        self.add_new(&name, blocks);
    }

    /// Renames the selected workout's draft: trimmed and cut to [`MAX_NAME_CHARS`]. An empty
    /// name is refused with [`NAME_REQUIRED`]; templates and other entries are ignored.
    /// Returns whether the draft changed.
    pub fn rename(&mut self, index: i32, name: &str) -> bool {
        if usize::try_from(index).ok() != Some(self.selected) {
            return false;
        }
        let name = name.trim();
        if name.is_empty() {
            if self.editable().is_some() {
                NAME_REQUIRED.clone_into(&mut self.name_error);
            }
            return false;
        }
        let Some(workout) = self.editable() else {
            return false;
        };
        let name = fields::cut(name, MAX_NAME_CHARS);
        if workout.name == name {
            self.name_error.clear();
            return false;
        }
        workout.name = name;
        self.name_error.clear();
        true
    }

    /// Deletes a saved workout and keeps it for one undo (its draft goes with it). A new
    /// workout's index drops it without undo and returns `false` (nothing stored changes). A
    /// selected workout that is deleted passes the selection to the entry now at its index if
    /// that is saved, else to the previous saved one, else to the first shown template, else to
    /// nothing. Another selection stays on its workout.
    ///
    /// Nothing is deleted while a save is written: the list stored next would lack the edit
    /// that is on its way, and the edit would land on another workout.
    pub fn delete(&mut self, index: i32) -> bool {
        if self.saving() {
            return false;
        }
        if self
            .draft
            .as_ref()
            .is_some_and(|d| d.new && usize::try_from(index).ok() == Some(d.index))
        {
            self.held = None;
            let _ = self.discard();
            return false;
        }
        let Some(index) = Self::index(index, self.saved.len()) else {
            return false;
        };
        let workout = self.saved.remove(index);
        self.rekey();
        self.deleted = Some(Deleted {
            index,
            workout,
            age: Duration::ZERO,
        });
        if self
            .draft
            .as_ref()
            .is_some_and(|d| !d.new && d.index == index)
        {
            self.draft = None;
        } else if let Some(d) = self.draft.as_mut().filter(|d| d.index > index) {
            d.index -= 1;
        }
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

    /// Restores the last deleted workout at its old place and selects it. Not while a save is
    /// written, as for [`Self::delete`]; the undo stays on offer.
    pub fn undo_delete(&mut self) -> bool {
        if self.saving() {
            return false;
        }
        let Some(Deleted { index, workout, .. }) = self.deleted.take() else {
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

    /// Time passes: the undo notice goes once it is [`UNDO_LIFETIME`] old. An undo that waits
    /// for the answer about unsaved changes, or for the save that answer started, keeps its
    /// workout.
    pub fn undo_tick(&mut self, elapsed: Duration) {
        let waits = |then: Option<&Leave>| then == Some(&Leave::UndoDelete);
        if waits(self.held.as_ref())
            || waits(self.saving.as_ref().and_then(|saving| saving.then.as_ref()))
        {
            return;
        }
        if let Some(deleted) = &mut self.deleted {
            deleted.age = deleted.age.saturating_add(elapsed);
            if deleted.age >= UNDO_LIFETIME {
                self.deleted = None;
            }
        }
    }

    /// The selected workout's draft, made from the saved workout on the first edit; `None`
    /// for a template or with nothing selected.
    fn editable(&mut self) -> Option<&mut Workout> {
        let selected = self.selected;
        if !self.draft.as_ref().is_some_and(|d| d.index == selected) {
            let workout = self.saved.get(selected)?.clone();
            self.draft = Some(Draft {
                index: selected,
                new: false,
                key: self.saved_keys.get(selected).cloned().unwrap_or_default(),
                workout,
            });
        }
        self.draft.as_mut().map(|d| &mut d.workout)
    }

    /// A structural edit (add, remove, move): row positions change, so a field error goes.
    pub fn edit_structure(&mut self, edit: impl FnOnce(&mut Vec<Block>) -> bool) -> bool {
        let Some(blocks) = self.editable().map(|w| &mut w.blocks) else {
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
        let Some(blocks) = self.editable().map(|w| &mut w.blocks) else {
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
                let Some(group) = editor::group_mut(blocks, at) else {
                    return Ok(false);
                };
                // The count's stepper: typed or a button, 1 and up; no number keeps it.
                let typed = typed::stepper_value(text, typed::Scale::ONE, 1, 1, u16::MAX.into());
                let Some(count) = typed
                    .and_then(|v| u16::try_from(v).ok())
                    .and_then(NonZeroU16::new)
                else {
                    return Ok(false);
                };
                let changed = *group.count != count;
                *group.count = count;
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

    /// *Skip last recovery* of the group whose header is `at`.
    pub fn set_skip_last_recovery(&mut self, at: StepRef, on: bool) -> bool {
        self.edit_row(at, |blocks| {
            let Some(group) = editor::group_mut(blocks, at) else {
                return Ok(false);
            };
            let changed = *group.skip_last_recovery != on;
            *group.skip_last_recovery = on;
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

    /// Applies pasted shorthand to the draft: replaces the selected workout's steps (name kept);
    /// on a template or nothing a new workout "Pasted workout" is made and selected (not saved).
    /// Empty text does nothing. Returns whether the draft changed.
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
            Some(current) => current.blocks = blocks,
            None => self.add_new("Pasted workout", blocks),
        }
        true
    }
}

/// "expected '@' at position 6" as "Expected '@' at position 6."
fn sentence(text: &str) -> String {
    format!("{}.", text.capitalized())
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
        Target::NoTarget { .. } => TargetMode::NoTarget,
        Target::Named(_) => TargetMode::Named,
        Target::Zone { .. } => TargetMode::Zone,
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
    /// Highest incline, 0.1 %; 0 or more (a step that keeps the incline counts as 0).
    pub peak_incline: i16,
    /// Lowest incline, 0.1 %; 0 or less (a step that keeps the incline counts as 0).
    pub low_incline: i16,
}

impl Figures {
    /// Whether a target lies above the caps.
    #[must_use]
    pub fn over(&self, caps: &UserCaps) -> bool {
        let (speed, incline) = self.each_over(caps);
        speed || incline
    }

    /// Whether a speed lies above the user's cap, and whether an incline does.
    #[must_use]
    pub fn each_over(&self, caps: &UserCaps) -> (bool, bool) {
        (
            self.peak_speed > caps.max_speed().centi_kmh(),
            self.peak_incline > caps.max_incline().deci_percent(),
        )
    }
}

/// Where the belt controller holds a step that asks for more: the lower of the user's limit
/// and the machine's maximum, per axis. For display only; the clamp itself is the
/// controller's ([`fennecpace_core::safety::caps`]), and nothing here is ever written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hold {
    /// Highest speed a step runs at, 0.01 km/h.
    pub speed: u16,
    /// Highest incline a step runs at, 0.1 %.
    pub incline: i16,
    /// The user's speed limit holds (it is below the machine's maximum, or no machine is
    /// known); otherwise the machine's maximum does.
    pub speed_by_user: bool,
    /// As [`Hold::speed_by_user`], for the incline.
    pub incline_by_user: bool,
}

impl Hold {
    /// The hold under `caps` on a machine with these maxima (`None`: not known).
    #[must_use]
    pub fn new(caps: &UserCaps, machine_speed: Option<u16>, machine_incline: Option<i16>) -> Self {
        let cap_speed = caps.max_speed().centi_kmh();
        let cap_incline = caps.max_incline().deci_percent();
        Self {
            speed: machine_speed.map_or(cap_speed, |max| max.min(cap_speed)),
            incline: machine_incline.map_or(cap_incline, |max| max.min(cap_incline)),
            speed_by_user: machine_speed.is_none_or(|max| cap_speed < max),
            incline_by_user: machine_incline.is_none_or(|max| cap_incline < max),
        }
    }

    /// The speed a step asking for `speed` runs at, if it is held (0.01 km/h).
    #[must_use]
    pub fn held_speed(&self, speed: u16) -> Option<u16> {
        (speed > self.speed).then_some(self.speed)
    }

    /// The incline a step asking for `incline` runs at, if it is held (0.1 %).
    #[must_use]
    pub fn held_incline(&self, incline: i16) -> Option<i16> {
        (incline > self.incline).then_some(self.incline)
    }

    /// What the start sheet says about a workout with these peaks: which steps are held and
    /// where, and where the user's own limit is changed. Empty when nothing is held.
    #[must_use]
    pub fn note(&self, peak_speed: u16, peak_incline: i16, units: Units) -> String {
        let mut notes = Vec::new();
        let mut by_user = 0;
        if self.held_speed(peak_speed).is_some() {
            let at = fields::speed_label(Speed::from_centi_kmh(self.speed), units);
            notes.push(if self.speed_by_user {
                by_user += 1;
                format!("Your limit is {at}; faster steps are held there.")
            } else {
                format!("This treadmill goes up to {at}; faster steps are held there.")
            });
        }
        if self.held_incline(peak_incline).is_some() {
            let at = fields::incline_label(Incline::from_deci_percent(self.incline));
            notes.push(if self.incline_by_user {
                by_user += 1;
                format!("Your limit is {at}; steeper steps are held there.")
            } else {
                format!("This treadmill goes up to {at}; steeper steps are held there.")
            });
        }
        match by_user {
            0 => {}
            1 => notes.push("Change it in Settings, Treadmill.".to_owned()),
            _ => notes.push("Change them in Settings, Treadmill.".to_owned()),
        }
        notes.join(" ")
    }
}

/// Works out the figures of `plan` (first [`MAX_STEPS`] steps).
#[must_use]
pub fn figures(plan: &Plan, offset: TodayOffset, increment: Speed) -> Figures {
    let mut duration = Some(Duration::ZERO);
    let mut distance = Some(0_u64);
    let mut peak_speed = 0;
    let mut peak_incline = 0_i16;
    let mut low_incline = 0_i16;
    for planned in plan.steps().take(MAX_STEPS) {
        let step = planned.step;
        let speed = target_speed(step.target, offset, increment);
        peak_speed = peak_speed.max(speed);
        let (up, down) = step.incline_range();
        peak_incline = peak_incline.max(up.deci_percent());
        low_incline = low_incline.min(down.deci_percent());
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
    if plan.total_steps() > MAX_STEPS as u64 {
        // The steps beyond the cut count too: the plan knows its time, nobody its distance.
        duration = duration.map(|_| plan.planned_time());
        distance = None;
    }
    Figures {
        duration,
        distance_m: distance,
        peak_speed,
        peak_incline,
        low_incline,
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
        low_incline: int(figures.low_incline),
        over_cap: figures.over(caps),
        over_text: match figures.each_over(caps) {
            (true, true) => "Speed and incline over limit",
            (true, false) => "Speed over limit",
            (false, true) => "Incline over limit",
            (false, false) => "",
        }
        .to_owned(),
        steps: int(plan.total_steps()),
        profile: profile(entry.workout, increment),
        group: entry.group.to_owned(),
        description: entry.description.to_owned(),
    }
}

/// Chart width of an open step, in nominal seconds: it has no planned length.
pub const OPEN_WEIGHT_S: u64 = 60;

/// Speed the chart takes for a step on a route when no speed is known, 0.01 km/h.
const ROUTE_SPEED: u16 = 1000;

/// Most bars a step on hills is drawn in.
const MAX_PIECES: u64 = 60;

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

/// The bars of the profile chart: the expanded plan (groups unrolled, *skip last recovery*
/// applied, cut at [`MAX_STEPS`]), each bar weighted by its estimated seconds, placed at the sum
/// of the weights before it, and pointing back at its editor row (see [`editor::rows`]: a group
/// is a header row followed by the rows of what it holds). The first bar of each pass of a
/// repeat group carries the round count and the weight of the pass's bars, for one "×N" bracket;
/// the first bar of an outer group carries the same in `outer_rounds` / `outer_weight`, for a
/// bracket one row up. The bars of a repeat group share `block` = its header's
/// `EditorRow.block` plus one, the bars of an outer group `outer_block` likewise; 0 marks a bar
/// outside such a group. The first bar says in `levels` how many bracket rows the chart needs.
/// A step on the hills of a route is drawn in up to [`MAX_PIECES`] bars.
/// A step that keeps the incline (`keeps_incline`) carries the incline of the step before it
/// as `incline`, 0 at the start of the plan (the belt's own incline is not known ahead).
#[must_use]
pub fn profile(workout: &Workout, increment: Speed) -> Vec<ProfileBar> {
    let mut chart = Chart {
        bars: Vec::new(),
        start: 0,
        carried: 0,
        carried_incline: 0,
        increment,
    };
    let mut row = 0_usize;
    let mut levels = 0;
    for (index, block) in workout.blocks.iter().enumerate() {
        if chart.full() {
            break;
        }
        let at = StepRef::top(index);
        match block {
            Block::Step(step) => {
                chart.push(step, row, 0, 0);
                row += 1;
            }
            Block::Repeat(repeat) => {
                levels = levels.max(1);
                chart.repeat(repeat, row, at, 0);
                row += 1 + repeat.steps.len();
            }
            Block::Outer(outer) => {
                levels = levels.max(2);
                let group = editor::row_block(at).saturating_add(1);
                let first = chart.bars.len();
                let rounds = outer.count.get();
                let drops = outer.skip_last_recovery
                    && matches!(outer.blocks.last(), Some(Block::Step(s)) if s.kind == StepKind::Recover);
                'rounds: for round in 1..=rounds {
                    let before = chart.bars.len();
                    let mut inner_row = row + 1;
                    for (i, inner) in outer.blocks.iter().enumerate() {
                        if chart.full() {
                            break 'rounds;
                        }
                        if round == rounds && drops && i + 1 == outer.blocks.len() {
                            break;
                        }
                        match inner {
                            Block::Step(step) => {
                                chart.push(step, inner_row, 0, group);
                                inner_row += 1;
                            }
                            Block::Repeat(repeat) => {
                                chart.repeat(repeat, inner_row, at_inner(index, i), group);
                                inner_row += 1 + repeat.steps.len();
                            }
                            // Too deep: one header row, never run.
                            Block::Outer(_) => inner_row += 1,
                        }
                    }
                    // A round without steps: nor will the others have any.
                    if chart.bars.len() == before {
                        break;
                    }
                }
                let weight = chart.weight_from(first);
                if let Some(bar) = chart.bars.get_mut(first) {
                    bar.outer_rounds = i32::from(rounds);
                    bar.outer_weight = weight;
                }
                row += 1 + outer
                    .blocks
                    .iter()
                    .map(|inner| match inner {
                        Block::Step(_) | Block::Outer(_) => 1,
                        Block::Repeat(repeat) => 1 + repeat.steps.len(),
                    })
                    .sum::<usize>();
            }
        }
    }
    if let Some(first) = chart.bars.first_mut() {
        first.levels = levels;
    }
    chart.bars
}

/// The header of block `inner` of the outer group at `outer`.
const fn at_inner(outer: usize, inner: usize) -> StepRef {
    StepRef::top(inner).within(outer)
}

/// The profile's bars while they are built.
struct Chart {
    bars: Vec<ProfileBar>,
    /// Sum of the weights so far.
    start: u64,
    /// Speed the belt runs into a step that keeps the speed (for distance estimates only).
    carried: u16,
    /// Incline the belt is at when a step keeps the incline.
    carried_incline: i16,
    increment: Speed,
}

impl Chart {
    fn full(&self) -> bool {
        self.bars.len() >= MAX_STEPS
    }

    fn weight_from(&self, first: usize) -> i32 {
        int(self
            .bars
            .get(first..)
            .unwrap_or_default()
            .iter()
            .map(|b| i64::from(b.weight))
            .sum::<i64>())
    }

    fn push(&mut self, step: &Step, row: usize, block: i32, outer_block: i32) {
        let speed = target_speed(step.target, TodayOffset::NONE, self.increment);
        if speed > 0 {
            self.carried = speed;
        }
        if let Some(incline) = step.incline {
            self.carried_incline = incline.deci_percent();
        }
        let hills = step.route.as_deref().filter(|_| step.follows_hills());
        let bar = ProfileBar {
            speed: int(speed),
            kind: step_kind(step.kind),
            open: step.end == StepEnd::Open,
            row: int(row),
            block,
            outer_block,
            ..ProfileBar::default()
        };
        let Some(route) = hills else {
            let weight = estimated_secs(step.end, self.carried);
            self.bars.push(ProfileBar {
                weight: int(weight),
                start: int(self.start),
                incline: i32::from(self.carried_incline),
                keeps_incline: step.incline.is_none(),
                step_weight: int(weight),
                ..bar
            });
            self.start = self.start.saturating_add(weight);
            return;
        };
        // On hills: pieces of equal length, each at the incline of its middle.
        let pace = if self.carried > 0 {
            self.carried
        } else {
            ROUTE_SPEED
        };
        let weight = estimated_secs(step.end, pace);
        let length = u64::from(match step.end {
            StepEnd::Distance(d) => d.metres(),
            StepEnd::Time(_) | StepEnd::Open => route.length().metres(),
        });
        let pieces = (length / u64::from(STRETCH_M)).clamp(1, MAX_PIECES);
        for piece in 0..pieces {
            let (from, to) = (weight * piece / pieces, weight * (piece + 1) / pieces);
            let middle = length * (2 * piece + 1) / (2 * pieces);
            self.carried_incline = route
                .incline_at(u32::try_from(middle).unwrap_or(u32::MAX))
                .map_or(0, Incline::deci_percent);
            self.bars.push(ProfileBar {
                weight: int(to - from),
                start: int(self.start.saturating_add(from)),
                incline: i32::from(self.carried_incline),
                piece: int(piece),
                step_weight: if piece == 0 { int(weight) } else { 0 },
                ..bar.clone()
            });
        }
        self.start = self.start.saturating_add(weight);
    }

    /// One pass of a repeat group whose header is editor row `header` at `at`.
    fn repeat(&mut self, repeat: &Repeat, header: usize, at: StepRef, outer_block: i32) {
        let group = editor::row_block(at).saturating_add(1);
        if repeat.steps.is_empty() {
            return;
        }
        let first = self.bars.len();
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
                if self.full() {
                    break 'rounds;
                }
                self.push(step, header + 1 + i, group, outer_block);
            }
        }
        let weight = self.weight_from(first);
        if let Some(bar) = self.bars.get_mut(first) {
            bar.rounds = i32::from(rounds);
            bar.group_weight = weight;
        }
    }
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
    use fennecpace_core::units::Distance;
    use fennecpace_core::workout::model::OuterRepeat;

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

    #[test]
    fn every_template_stays_below_the_default_caps() {
        use super::super::settings::{DEFAULT_CAP_INCLINE, DEFAULT_CAP_SPEED};
        let list = Catalogue::new();
        assert_eq!(list.templates.len(), 22);
        for template in &list.templates {
            let key = template.key;
            let w = &template.workout;
            let f = figures(&Plan::new(w), TodayOffset::NONE, PREVIEW_INCREMENT);
            assert_eq!(w.validate(), Ok(()), "{key}");
            assert!(f.peak_speed > 0, "{key}");
            assert!(
                f.peak_speed < DEFAULT_CAP_SPEED,
                "{key}: fastest step {} is not below the default cap {DEFAULT_CAP_SPEED}",
                f.peak_speed
            );
            assert!(
                f.peak_incline < DEFAULT_CAP_INCLINE,
                "{key}: steepest step {} is not below the default cap {DEFAULT_CAP_INCLINE}",
                f.peak_incline
            );
        }
    }

    fn workout(blocks: Vec<Block>) -> Workout {
        Workout {
            id: WorkoutId::from_u128(0x100),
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

    fn outer(count: u16, blocks: Vec<Block>, skip: bool) -> Block {
        Block::Outer(fennecpace_core::workout::model::OuterRepeat {
            count: NonZeroU16::new(count).unwrap_or(NonZeroU16::MIN),
            blocks,
            skip_last_recovery: skip,
        })
    }

    #[test]
    fn outer_group_expands_with_a_bracket_per_pass_and_one_over_all() {
        // Rows: 0 warm-up, 1 outer header, 2 repeat header, 3 work, 4 recover, 5 rest,
        // 6 cool-down.
        let blocks = vec![
            Block::Step(step(StepKind::Warmup, secs(600), 1000, None)),
            outer(
                2,
                vec![
                    repeat(
                        2,
                        vec![
                            step(StepKind::Work, secs(40), 1600, None),
                            step(StepKind::Recover, secs(180), 900, None),
                        ],
                        true,
                    ),
                    Block::Step(step(StepKind::Recover, secs(300), 900, None)),
                ],
                true,
            ),
            Block::Step(step(StepKind::Cooldown, secs(300), 900, None)),
        ];
        let b = bars(blocks.clone());
        let rows: Vec<i32> = b.iter().map(|x| x.row).collect();
        // The last round drops the rest, each pass of the repeat its last recovery.
        assert_eq!(rows, [0, 3, 4, 3, 5, 3, 4, 3, 6]);
        let inner = editor::row_block(StepRef::top(0).within(1)) + 1;
        let group = editor::row_block(StepRef::top(1)) + 1;
        let in_repeat: Vec<i32> = b.iter().map(|x| x.block).collect();
        assert_eq!(
            in_repeat,
            [0, inner, inner, inner, 0, inner, inner, inner, 0]
        );
        let in_outer: Vec<i32> = b.iter().map(|x| x.outer_block).collect();
        assert_eq!(
            in_outer,
            [0, group, group, group, group, group, group, group, 0]
        );
        let rounds: Vec<i32> = b.iter().map(|x| x.rounds).collect();
        assert_eq!(rounds, [0, 2, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!((b[1].group_weight, b[5].group_weight), (260, 260));
        let outer_rounds: Vec<i32> = b.iter().map(|x| x.outer_rounds).collect();
        assert_eq!(outer_rounds, [0, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(b[1].outer_weight, 260 + 300 + 260);
        assert_eq!(b[0].levels, 2);
        assert_eq!(b[8].start, 600 + 820);
        // Same steps as the plan a run follows, and the rows the editor shows.
        let w = workout(blocks);
        assert_eq!(b.len() as u64, Plan::new(&w).total_steps());
        let zones = super::super::pace_zones::PaceZones::default();
        let ctx = editor::RowContext {
            zones: &zones,
            units: Units::Metric,
            increment: PREVIEW_INCREMENT,
            caps: UserCaps::new(Speed::from_centi_kmh(2000), Incline::from_deci_percent(100)),
        };
        let (editor_rows, _) = editor::rows(&w, None, ctx);
        assert_eq!(editor_rows.len(), 7);
        for bar in &b {
            let row = usize::try_from(bar.row)
                .ok()
                .and_then(|i| editor_rows.get(i));
            assert_eq!(
                row.map(|r| (r.kind, r.belt_speed)),
                Some((view::EditorRowKind::Step, bar.speed)),
                "bar row {}",
                bar.row
            );
        }
    }

    #[test]
    fn bracket_rows_follow_the_groups_of_the_workout() {
        let single = || Block::Step(step(StepKind::Work, secs(60), 1000, None));
        assert_eq!(bars(vec![single()])[0].levels, 0);
        assert_eq!(
            bars(vec![
                single(),
                repeat(2, vec![step(StepKind::Work, secs(60), 1000, None)], false)
            ])[0]
                .levels,
            1
        );
        assert_eq!(bars(vec![outer(2, vec![single()], false)])[0].levels, 2);
    }

    #[test]
    fn outer_groups_at_their_largest_stop_at_the_bar_limit() {
        let b = bars(vec![
            outer(
                u16::MAX,
                vec![repeat(
                    u16::MAX,
                    vec![step(StepKind::Work, secs(1), 1000, None)],
                    false,
                )],
                false,
            ),
            Block::Step(step(StepKind::Cooldown, secs(60), 900, None)),
        ]);
        assert_eq!(b.len(), MAX_STEPS);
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

    fn figures_of(blocks: Vec<Block>) -> Figures {
        figures(
            &Plan::new(&workout(blocks)),
            TodayOffset::NONE,
            PREVIEW_INCREMENT,
        )
    }

    #[test]
    fn step_that_keeps_the_incline_carries_the_one_before_it() {
        let b = bars(vec![
            Block::Step(step(StepKind::Work, secs(60), 1000, Some(80))),
            Block::Step(step(StepKind::Recover, secs(60), 800, None)),
            Block::Step(step(StepKind::Work, secs(60), 1000, Some(0))),
            Block::Step(step(StepKind::Recover, secs(60), 800, None)),
        ]);
        let lane: Vec<_> = b.iter().map(|b| (b.incline, b.keeps_incline)).collect();
        assert_eq!(lane, [(80, false), (80, true), (0, false), (0, true)]);
    }

    #[test]
    fn carried_incline_runs_through_the_rounds_of_a_repeat() {
        // Round 2's work keeps the incline the recovery of round 1 set.
        let b = bars(vec![repeat(
            2,
            vec![
                step(StepKind::Work, secs(60), 1500, None),
                step(StepKind::Recover, secs(60), 1000, Some(150)),
            ],
            false,
        )]);
        let lane: Vec<_> = b.iter().map(|b| b.incline).collect();
        assert_eq!(lane, [0, 150, 150, 150]);
    }

    #[test]
    fn negative_incline_reaches_the_bars_and_the_low_figure() {
        let blocks = || {
            vec![
                Block::Step(step(StepKind::Work, secs(60), 1000, Some(-50))),
                Block::Step(step(StepKind::Work, secs(60), 1000, Some(-15))),
            ]
        };
        let b = bars(blocks());
        assert_eq!((b[0].incline, b[1].incline), (-50, -15));
        let f = figures_of(blocks());
        // Only descents: the scale still reaches 0 at the top.
        assert_eq!((f.peak_incline, f.low_incline), (0, -50));
    }

    #[test]
    fn incline_range_spans_the_climbs_and_the_descents() {
        let f = figures_of(vec![
            Block::Step(step(StepKind::Work, secs(60), 1000, Some(100))),
            Block::Step(step(StepKind::Work, secs(60), 1000, None)),
            Block::Step(step(StepKind::Recover, secs(60), 1000, Some(-30))),
        ]);
        assert_eq!((f.peak_incline, f.low_incline), (100, -30));
    }

    #[test]
    fn workout_without_incline_has_an_empty_range() {
        // Steps at 0 % and steps that keep the incline: no lane.
        let f = figures_of(vec![
            Block::Step(step(StepKind::Work, secs(60), 1000, Some(0))),
            Block::Step(step(StepKind::Work, secs(60), 1000, None)),
        ]);
        assert_eq!((f.peak_incline, f.low_incline), (0, 0));
        let empty = figures_of(Vec::new());
        assert_eq!((empty.peak_incline, empty.low_incline), (0, 0));
    }

    #[test]
    fn single_step_with_an_incline_is_both_ends_of_the_range_and_zero() {
        let blocks = || vec![Block::Step(step(StepKind::Work, secs(600), 1000, Some(25)))];
        let f = figures_of(blocks());
        assert_eq!((f.peak_incline, f.low_incline), (25, 0));
        let b = bars(blocks());
        assert_eq!((b.len(), b[0].incline, b[0].weight), (1, 25, 600));
    }

    #[test]
    fn zero_length_step_weighs_nothing_but_keeps_its_incline() {
        // A 0:00 step: no width on the time axis, the next one starts where it does.
        let b = bars(vec![
            Block::Step(step(StepKind::Work, secs(0), 1000, Some(40))),
            Block::Step(step(StepKind::Work, secs(60), 1000, None)),
        ]);
        assert_eq!((b[0].weight, b[0].incline), (0, 40));
        assert_eq!((b[1].start, b[1].incline), (0, 40));
        assert_eq!(
            figures_of(vec![Block::Step(step(
                StepKind::Work,
                secs(0),
                1000,
                Some(40)
            ))])
            .peak_incline,
            40
        );
    }

    #[test]
    fn extreme_inclines_saturate_nowhere() {
        // The full i16 range passes through unchanged (the chart clamps to its scale).
        let f = figures_of(vec![
            Block::Step(step(StepKind::Work, secs(60), 1000, Some(i16::MAX))),
            Block::Step(step(StepKind::Work, secs(60), 1000, Some(i16::MIN))),
        ]);
        assert_eq!((f.peak_incline, f.low_incline), (i16::MAX, i16::MIN));
    }

    #[test]
    fn summary_carries_the_incline_range() {
        let w = workout(vec![
            Block::Step(step(StepKind::Work, secs(60), 1000, Some(60))),
            Block::Step(step(StepKind::Recover, secs(60), 800, Some(-20))),
        ]);
        let entry = Entry {
            key: "k",
            workout: &w,
            builtin: false,
            group: "",
            description: "",
        };
        let caps = UserCaps::new(Speed::from_centi_kmh(2000), Incline::from_deci_percent(100));
        let s = summary(entry, &caps, PREVIEW_INCREMENT);
        assert_eq!((s.peak_incline, s.low_incline), (60, -20));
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
    fn groups_without_steps_end_at_once_and_draw_nothing() {
        let most = NonZeroU16::MAX;
        let empty = || {
            Block::Repeat(Repeat {
                count: most,
                steps: Vec::new(),
                skip_last_recovery: false,
            })
        };
        // Round by round this would take billions of passes.
        let outer = Block::Outer(OuterRepeat {
            count: most,
            blocks: vec![empty(), empty()],
            skip_last_recovery: false,
        });
        assert!(bars(vec![empty(), outer]).is_empty());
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
            group: "",
            description: "",
        };
        let caps =
            |kmh: u16| UserCaps::new(Speed::from_centi_kmh(kmh), Incline::from_deci_percent(100));
        let over = summary(entry, &caps(1200), PREVIEW_INCREMENT);
        assert!(over.over_cap);
        assert_eq!(over.over_text, "Speed over limit");
        assert_eq!((over.peak_speed, over.peak_incline), (1300, 20));
        assert!(!summary(entry, &caps(1300), PREVIEW_INCREMENT).over_cap);
    }

    /// A saved workout with one step.
    fn named(id: u128, name: &str) -> Workout {
        Workout {
            id: WorkoutId::from_u128(id),
            name: name.to_owned(),
            blocks: vec![Block::Step(step(StepKind::Work, secs(60), 1000, None))],
        }
    }

    /// A list of these saved workouts with the one at `selected` selected.
    fn catalogue(saved: Vec<Workout>, selected: i32) -> Catalogue {
        let mut list = Catalogue::new().with_saved(saved);
        list.select(selected);
        list
    }

    fn shown_name(list: &Catalogue) -> Option<&str> {
        list.shown().map(|w| w.name.as_str())
    }

    #[test]
    fn a_sync_that_empties_the_list_selects_nothing() {
        let mut list = catalogue(vec![named(1, "A"), named(2, "B")], 1);
        list.synced(Vec::new(), &[]);
        assert!(list.is_empty());
        assert_eq!((list.selected_index(), shown_name(&list)), (0, None));
        // And the first that comes into an empty list is selected.
        list.synced(vec![named(3, "C")], &[]);
        assert_eq!(shown_name(&list), Some("C"));
    }

    #[test]
    fn the_selection_follows_its_workout_through_a_sync() {
        let mut list = catalogue(vec![named(1, "A"), named(2, "B")], 0);
        list.synced(vec![named(3, "C"), named(2, "B"), named(1, "A")], &[]);
        assert_eq!(list.selected_index(), 2);
        // Under another id.
        let renamed = [(WorkoutId::from_u128(1), WorkoutId::from_u128(9))];
        list.synced(vec![named(3, "C"), named(9, "A"), named(2, "B")], &renamed);
        assert_eq!(list.selected_index(), 1);
        assert_eq!(
            list.selected().map(|e| e.key.to_owned()),
            Some(id_key(WorkoutId::from_u128(9)))
        );
    }

    #[test]
    fn when_the_last_one_is_selected_and_goes_the_new_last_one_is() {
        let mut list = catalogue(vec![named(1, "A"), named(2, "B"), named(3, "C")], 2);
        list.synced(vec![named(1, "A"), named(2, "B")], &[]);
        assert_eq!(shown_name(&list), Some("B"));
    }

    #[test]
    fn unsaved_changes_follow_a_workout_that_only_moved_or_got_another_id() {
        let mut list = catalogue(vec![named(1, "A"), named(2, "B")], 0);
        assert!(list.rename(0, "Mine"));
        let renamed = [(WorkoutId::from_u128(1), WorkoutId::from_u128(9))];
        list.synced(vec![named(2, "B"), named(9, "A")], &renamed);
        assert!(list.dirty() && !list.selected_is_new());
        assert_eq!(list.selected_index(), 1);
        assert_eq!(shown_name(&list), Some("Mine"));
        assert_eq!(list.save(), Some(vec![named(2, "B"), named(9, "Mine")]));
    }

    #[test]
    fn the_second_name_of_the_longest_name_is_no_longer() {
        let longest = "x".repeat(MAX_NAME_CHARS);
        let mut list = catalogue(vec![named(1, "A")], 0);
        assert!(list.rename(0, &longest));
        list.synced(vec![named(1, "Theirs")], &[]);
        let name = shown_name(&list).unwrap_or_default();
        assert!(name.ends_with(OTHER_DEVICE));
        assert_eq!(name.chars().count(), MAX_NAME_CHARS);
        assert!(list.selected_is_new());
    }

    #[test]
    fn a_new_workout_and_a_selected_template_move_with_the_list() {
        let mut list = catalogue(Vec::new(), 0);
        list.new_workout();
        list.synced(vec![named(1, "A"), named(2, "B")], &[]);
        assert!(list.selected_is_new());
        assert_eq!((list.selected_index(), list.len()), (2, 3));

        let mut list = catalogue(vec![named(1, "A")], 0);
        list.show_templates(true);
        list.select(2);
        let template = shown_name(&list).map(str::to_owned);
        list.synced(vec![named(1, "A"), named(2, "B")], &[]);
        assert_eq!(list.selected_index(), 3);
        assert_eq!(shown_name(&list).map(str::to_owned), template);
    }

    #[test]
    fn an_undo_ends_only_when_its_workout_came_back() {
        for back in [true, false] {
            let mut list = catalogue(vec![named(1, "A"), named(2, "B")], 0);
            assert!(list.delete(0));
            let mut synced = vec![named(2, "B")];
            if back {
                synced.push(named(1, "A"));
            }
            list.synced(synced, &[]);
            assert_eq!(list.last_deleted().is_none(), back);
            assert_eq!(list.undo_delete(), !back);
            assert_eq!(list.saved().len(), 2, "once, not twice");
        }
    }
}
