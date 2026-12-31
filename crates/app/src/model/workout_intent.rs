//! What the Workouts page asks for: list, names, editor, paste, and leaving a draft.

use super::editor::row_ref;
use super::types::{Command, UiIntent};
use super::workouts::Leave;
use super::{App, editor, view, workouts};

impl App {
    /// Something that leaves the workout being edited: done now without unsaved changes, else
    /// held until the user answers the prompt (see [`workouts`]).
    pub(super) fn leave_workout(&mut self, leave: Leave) {
        if let Some(leave) = self.catalogue.leave(leave) {
            self.do_leave(leave);
        }
    }

    /// Does a leave once the draft is resolved.
    pub(super) fn do_leave(&mut self, leave: Leave) {
        let c = &mut self.catalogue;
        match leave {
            Leave::Select(index) => c.select(index),
            Leave::NewWorkout => c.new_workout(),
            Leave::Duplicate(index) => c.duplicate(index),
            Leave::ShowTemplates => c.show_templates(true),
            Leave::UndoDelete => {
                if c.undo_delete() {
                    self.save_workouts();
                }
            }
            Leave::Back => self.editor_closed = self.editor_closed.wrapping_add(1),
            Leave::Page(page) => self.navigate(page),
            Leave::Start => self.start_selected(),
        }
    }

    /// The Workouts page: list, names, editor, paste. Edits change the draft only; Save
    /// stores it, delete and undo store at once. Edits of a template are ignored (the
    /// catalogue refuses them).
    pub(super) fn workout_intent(&mut self, intent: UiIntent) {
        let units = self.settings.units;
        // Of these intents only a delete changes what is stored; the others return whether
        // the draft changed.
        let deletes = matches!(intent, UiIntent::DeleteWorkout(_));
        // A step's zone is chosen from the zone list, which the catalogue does not know.
        if let UiIntent::SetField {
            block,
            step,
            field: view::EditorField::Zone,
            text,
        } = &intent
        {
            if let Some(at) = row_ref(*block, *step) {
                self.set_step_zone(at, text);
            }
            return;
        }
        let max_incline = self.plan_caps().max_incline();
        let c = &mut self.catalogue;
        let changed = match intent {
            UiIntent::SelectWorkout(index) => {
                self.leave_workout(Leave::Select(index));
                false
            }
            UiIntent::NewWorkout => {
                self.leave_workout(Leave::NewWorkout);
                false
            }
            UiIntent::ShowTemplates(true) => {
                self.leave_workout(Leave::ShowTemplates);
                false
            }
            UiIntent::ShowTemplates(false) => {
                c.show_templates(false);
                false
            }
            UiIntent::DuplicateWorkout(index) => {
                self.leave_workout(Leave::Duplicate(index));
                false
            }
            UiIntent::UndoDelete => {
                self.leave_workout(Leave::UndoDelete);
                false
            }
            UiIntent::LeaveEditor => {
                self.leave_workout(Leave::Back);
                false
            }
            UiIntent::LeaveToPage(page) => {
                self.leave_workout(Leave::Page(page));
                false
            }
            UiIntent::SaveWorkout => {
                if let Some(list) = c.save() {
                    self.out.push(Command::SaveWorkouts(list));
                }
                false
            }
            UiIntent::DiscardWorkout => {
                if let Some(leave) = c.discard() {
                    self.do_leave(leave);
                }
                false
            }
            UiIntent::KeepEditing => {
                c.keep_editing();
                false
            }
            UiIntent::RenameWorkout(index, name) => {
                c.rename(index, &name);
                false
            }
            UiIntent::DeleteWorkout(index) => {
                let deleted = c.delete(index);
                if let Some(id) = c.last_deleted().filter(|_| deleted) {
                    self.note_deleted([crate::sync::records::workout_key(id)]);
                }
                deleted
            }
            UiIntent::DismissUndo => {
                c.dismiss_undo();
                false
            }
            UiIntent::AddStep => c.edit_structure(editor::add_step),
            UiIntent::AddRepeat => c.edit_structure(editor::add_repeat),
            UiIntent::AddStepToRepeat(block) => match row_ref(block, -1) {
                Some(at) => c.edit_structure(|b| editor::add_step_to_repeat(b, at)),
                None => false,
            },
            UiIntent::AddRepeatToRepeat(block) => match row_ref(block, -1) {
                Some(at) => c.edit_structure(|b| editor::add_repeat_to_repeat(b, at)),
                None => false,
            },
            UiIntent::SplitRounds(block) => match row_ref(block, -1) {
                Some(at) => c.edit_structure(|b| editor::split_rounds(b, at)),
                None => false,
            },
            UiIntent::SuggestInclines => {
                c.edit_structure(|b| editor::suggest_inclines(b, max_incline))
            }
            UiIntent::RemoveRow { block, step } => match row_ref(block, step) {
                Some(at) => c.edit_structure(|b| editor::remove(b, at)),
                None => false,
            },
            UiIntent::MoveRow { block, step, delta } => match row_ref(block, step) {
                Some(at) => c.edit_structure(|b| editor::move_row(b, at, delta)),
                None => false,
            },
            UiIntent::SetStepKind { block, step, kind } => match row_ref(block, step) {
                Some(at) => c.set_step(at, |s| s.kind = workouts::core_step_kind(kind)),
                None => false,
            },
            UiIntent::SetStepEnd { block, step, end } => match row_ref(block, step) {
                Some(at) => c.set_step(at, |s| editor::set_end(s, end)),
                None => false,
            },
            UiIntent::SetTargetMode { block, step, mode } => match row_ref(block, step) {
                Some(at) => c.set_step(at, |s| editor::set_target_mode(s, mode)),
                None => false,
            },
            UiIntent::SetField {
                block,
                step,
                field,
                text,
            } => match row_ref(block, step) {
                Some(at) => c.set_field(at, field, &text, units),
                None => false,
            },
            UiIntent::SetSkipLastRecovery(block, on) => match row_ref(block, -1) {
                Some(at) => c.set_skip_last_recovery(at, on),
                None => false,
            },
            UiIntent::PasteEdited(text) => {
                c.paste_edited(&text);
                false
            }
            UiIntent::PasteApply(text) => c.paste_apply(&text),
            _ => false,
        };
        if changed && deletes {
            self.save_workouts();
        }
    }
}
