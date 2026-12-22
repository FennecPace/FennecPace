//! Explicit save of the workout editor: edits change a draft, Save stores it, and whatever
//! leaves unsaved changes asks first (Save, Discard, Keep editing).

use std::time::Duration;

use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target, Workout, WorkoutId};
use fennecpace_sim::SimConfig;

use super::Rig;
use crate::model::settings::Settings;
use crate::model::toasts::UNDO_LIFETIME;
use crate::model::view::{EditorField, LeavePrompt, Page};
use crate::model::workouts::SAVE_FAILED;
use crate::model::{App, Command, Input, UiIntent};

fn saved(id: u128, name: &str) -> Workout {
    Workout {
        id: WorkoutId::from_u128(id),
        name: name.to_owned(),
        blocks: vec![Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Time(Duration::from_secs(60)),
            Target::Keep,
        ))],
    }
}

/// A rig with two saved workouts, A selected.
fn rig() -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(
        super::agreed(Settings::default()),
        Some("simulated-treadmill"),
    )
    .with_workouts(vec![saved(0x100, "A"), saved(0x101, "B")]);
    rig
}

fn saves(rig: &Rig) -> Vec<Vec<Workout>> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            Command::SaveWorkouts(list) => Some(list.clone()),
            _ => None,
        })
        .collect()
}

fn set_end(rig: &mut Rig, text: &str) {
    rig.ui(UiIntent::SetField {
        block: 0,
        step: -1,
        field: EditorField::End,
        text: text.to_owned(),
    });
}

/// A's only step ends after 2:30 instead of 1:00.
fn edit(rig: &mut Rig) {
    set_end(rig, "2:30");
}

fn prompt(rig: &Rig) -> LeavePrompt {
    rig.view().workouts.leave_prompt
}

#[test]
fn save_is_off_without_changes() {
    let mut rig = rig();
    let view = rig.view().workouts;
    assert!(!view.dirty);
    assert!(!view.can_save);
    rig.ui(UiIntent::SaveWorkout);
    assert!(saves(&rig).is_empty());
}

#[test]
fn an_edit_back_to_the_saved_value_is_no_change() {
    let mut rig = rig();
    edit(&mut rig);
    assert!(rig.view().workouts.dirty);
    set_end(&mut rig, "1:00");
    let view = rig.view().workouts;
    assert!(!view.dirty);
    assert!(!view.can_save);
}

#[test]
fn edit_then_save_writes_once() {
    let mut rig = rig();
    edit(&mut rig);
    assert!(saves(&rig).is_empty(), "an edit is not stored");
    assert!(rig.view().workouts.can_save);
    rig.ui(UiIntent::SaveWorkout);
    let stored = saves(&rig);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].len(), 2);
    assert_eq!(
        stored[0][0].blocks,
        vec![Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Time(Duration::from_secs(150)),
            Target::Keep,
        ))]
    );
    let view = rig.view().workouts;
    assert!(!view.dirty && !view.can_save);
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(saves(&rig).len(), 1, "nothing left to save");
}

#[test]
fn edit_then_discard_writes_nothing_and_restores() {
    let mut rig = rig();
    edit(&mut rig);
    rig.ui(UiIntent::SelectWorkout(1));
    assert_eq!(prompt(&rig), LeavePrompt::Leave);
    assert_eq!(rig.view().workouts.selected_index, 0, "not left yet");
    rig.ui(UiIntent::DiscardWorkout);
    let view = rig.view().workouts;
    assert_eq!(view.leave_prompt, LeavePrompt::None);
    assert_eq!(view.selected_index, 1, "the leave goes on");
    rig.ui(UiIntent::SelectWorkout(0));
    assert_eq!(rig.view().workouts.editor_rows[0].end_text, "1:00");
    assert!(saves(&rig).is_empty());
}

#[test]
fn keep_editing_stays_with_the_changes() {
    let mut rig = rig();
    edit(&mut rig);
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::KeepEditing);
    let view = rig.view().workouts;
    assert_eq!(view.leave_prompt, LeavePrompt::None);
    assert_eq!(view.selected_index, 0);
    assert!(view.dirty);
    assert_eq!(view.editor_rows[0].end_text, "2:30");
    assert!(saves(&rig).is_empty());
}

#[test]
fn save_in_the_prompt_stores_then_leaves() {
    let mut rig = rig();
    edit(&mut rig);
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(saves(&rig).len(), 1);
    let view = rig.view().workouts;
    assert_eq!(view.selected_index, 1);
    assert_eq!(view.leave_prompt, LeavePrompt::None);
    assert!(!view.dirty);
}

#[test]
fn a_new_workout_is_listed_but_not_stored_until_saved() {
    let mut rig = rig();
    rig.ui(UiIntent::NewWorkout);
    let view = rig.view().workouts;
    assert_eq!(view.workouts.len(), 3);
    assert_eq!(view.selected_index, 2);
    assert!(view.selected_new && view.dirty && view.can_save);
    assert!(saves(&rig).is_empty());
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(saves(&rig)[0].len(), 3);
    assert!(!rig.view().workouts.selected_new);
}

#[test]
fn a_discarded_new_workout_leaves_the_list_unchanged() {
    let mut rig = rig();
    rig.ui(UiIntent::NewWorkout);
    rig.ui(UiIntent::SelectWorkout(0));
    assert_eq!(
        prompt(&rig),
        LeavePrompt::Leave,
        "a new workout counts as changed"
    );
    rig.ui(UiIntent::DiscardWorkout);
    let view = rig.view().workouts;
    assert_eq!(
        view.workouts
            .iter()
            .map(|w| w.name.as_str())
            .collect::<Vec<_>>(),
        ["A", "B"]
    );
    assert_eq!(view.selected_index, 0);
    assert!(saves(&rig).is_empty());
}

#[test]
fn discarding_a_new_workout_moves_the_selection_to_the_previous_entry() {
    let mut rig = rig();
    rig.ui(UiIntent::NewWorkout);
    rig.ui(UiIntent::LeaveEditor);
    rig.ui(UiIntent::DiscardWorkout);
    let view = rig.view().workouts;
    assert_eq!(view.workouts.len(), 2);
    assert_eq!(view.selected_index, 1);
    assert_eq!(view.editor_closed, 1);
}

#[test]
fn deleting_a_new_workout_drops_it_without_storing() {
    let mut rig = rig();
    rig.ui(UiIntent::NewWorkout);
    rig.ui(UiIntent::DeleteWorkout(2));
    let view = rig.view().workouts;
    assert_eq!(view.workouts.len(), 2);
    assert_eq!(view.selected_index, 1);
    assert_eq!(view.undo_text, "");
    assert!(saves(&rig).is_empty());
}

#[test]
fn every_leave_path_asks_with_changes() {
    let leaves = [
        UiIntent::SelectWorkout(1),
        UiIntent::NewWorkout,
        UiIntent::DuplicateWorkout(1),
        UiIntent::ShowTemplates(true),
        UiIntent::UndoDelete,
        UiIntent::LeaveEditor,
        UiIntent::LeaveToPage(Page::History),
    ];
    for leave in leaves {
        let mut rig = rig();
        rig.ui(UiIntent::NewWorkout);
        rig.ui(UiIntent::SaveWorkout);
        // Something to undo: delete the new one again; then select and change A.
        rig.ui(UiIntent::DeleteWorkout(2));
        rig.ui(UiIntent::SelectWorkout(0));
        edit(&mut rig);
        let before = rig.view();
        rig.ui(leave.clone());
        let view = rig.view();
        assert_eq!(view.workouts.leave_prompt, LeavePrompt::Leave, "{leave:?}");
        assert_eq!(view.workouts.selected_index, 0, "{leave:?}");
        assert_eq!(view.workouts.workouts.len(), 2, "{leave:?}");
        assert_eq!(view.nav, before.nav, "{leave:?}");
        assert_eq!(
            view.workouts.editor_closed, before.workouts.editor_closed,
            "{leave:?}"
        );
    }
}

#[test]
fn an_undo_that_waits_for_an_answer_does_not_run_out() {
    let mut rig = rig();
    rig.ui(UiIntent::DeleteWorkout(1));
    rig.ui(UiIntent::SelectWorkout(0));
    edit(&mut rig);
    rig.ui(UiIntent::UndoDelete);
    assert_eq!(prompt(&rig), LeavePrompt::Leave);
    rig.advance(UNDO_LIFETIME * 2);
    rig.ui(UiIntent::DiscardWorkout);
    assert_eq!(rig.view().workouts.workouts.len(), 2, "back in the list");
}

/// Saves the edit of A with B deleted before, and leaves the store's answers to the test.
fn saving_with_an_undo_waiting() -> Rig {
    let mut rig = rig();
    rig.ui(UiIntent::DeleteWorkout(1));
    edit(&mut rig);
    rig.ui(UiIntent::UndoDelete);
    assert_ne!(prompt(&rig), LeavePrompt::None);
    let _unanswered = rig.app.handle(Input::Ui(UiIntent::SaveWorkout));
    rig
}

#[test]
fn an_undo_that_waits_for_the_save_does_not_run_out() {
    let mut rig = saving_with_an_undo_waiting();
    rig.advance(UNDO_LIFETIME + Duration::from_secs(1));
    rig.input(Input::WorkoutsSaved(Ok(())));
    let view = rig.view().workouts;
    let names: Vec<&str> = view.workouts.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["A", "B"]);
}

#[test]
fn nothing_is_deleted_while_a_save_is_written() {
    let mut rig = rig();
    rig.ui(UiIntent::SelectWorkout(1));
    edit(&mut rig);
    let _unanswered = rig.app.handle(Input::Ui(UiIntent::SaveWorkout));
    rig.ui(UiIntent::DeleteWorkout(0));
    assert!(
        saves(&rig).is_empty(),
        "no list without the edit follows the save"
    );
    assert_eq!(rig.view().workouts.workouts.len(), 2);
    rig.input(Input::WorkoutsSaved(Ok(())));
    rig.ui(UiIntent::DeleteWorkout(0));
    let stored = saves(&rig);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].len(), 1);
    assert_eq!(stored[0][0].name, "B");
    assert_eq!(
        stored[0][0].blocks,
        {
            let mut b = saved(0x101, "B").blocks;
            if let Block::Step(step) = &mut b[0] {
                step.end = StepEnd::Time(Duration::from_secs(150));
            }
            b
        },
        "with the edit"
    );
}

#[test]
fn start_with_changes_asks_to_save_and_start() {
    let mut rig = rig();
    edit(&mut rig);
    rig.ui(UiIntent::StartSelected);
    assert_eq!(prompt(&rig), LeavePrompt::Start);
    // Not connected: once saved, Start shows where to connect.
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(saves(&rig).len(), 1);
    assert_eq!(prompt(&rig), LeavePrompt::None);
    assert_eq!(rig.view().nav.page, Page::Devices);
}

#[test]
fn without_changes_nothing_asks() {
    let mut rig = rig();
    rig.ui(UiIntent::SelectWorkout(1));
    assert_eq!(rig.view().workouts.selected_index, 1);
    rig.ui(UiIntent::LeaveEditor);
    assert_eq!(rig.view().workouts.editor_closed, 1);
    rig.ui(UiIntent::LeaveToPage(Page::History));
    let view = rig.view();
    assert_eq!(view.nav.page, Page::History);
    assert_eq!(view.workouts.leave_prompt, LeavePrompt::None);
    assert!(saves(&rig).is_empty());
}

#[test]
fn back_and_page_go_on_after_discard() {
    let mut rig = rig();
    edit(&mut rig);
    rig.ui(UiIntent::LeaveEditor);
    rig.ui(UiIntent::DiscardWorkout);
    assert_eq!(rig.view().workouts.editor_closed, 1);
    edit(&mut rig);
    rig.ui(UiIntent::LeaveToPage(Page::Settings));
    rig.ui(UiIntent::DiscardWorkout);
    assert_eq!(rig.view().nav.page, Page::Settings);
    assert!(saves(&rig).is_empty());
}

#[test]
fn a_failed_write_keeps_the_draft_and_says_why() {
    let mut rig = rig();
    rig.workouts_save_error = Some("disk full".to_owned());
    edit(&mut rig);
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::SaveWorkout);
    let view = rig.view().workouts;
    assert_eq!(view.save_error, format!("{SAVE_FAILED}disk full"));
    assert_eq!(view.selected_index, 0, "the leave is dropped");
    assert_eq!(view.leave_prompt, LeavePrompt::None);
    assert!(
        view.dirty && view.can_save,
        "the draft stays, ready to retry"
    );
    assert_eq!(view.editor_rows[0].end_text, "2:30");
    // Retry works once the store does.
    rig.workouts_save_error = None;
    rig.ui(UiIntent::SaveWorkout);
    let view = rig.view().workouts;
    assert_eq!(view.save_error, "");
    assert!(!view.dirty);
}

#[test]
fn a_failed_write_of_a_new_workout_keeps_it_unsaved() {
    let mut rig = rig();
    rig.workouts_save_error = Some("read-only".to_owned());
    rig.ui(UiIntent::NewWorkout);
    rig.ui(UiIntent::SaveWorkout);
    let view = rig.view().workouts;
    assert!(view.selected_new);
    assert_eq!(view.workouts.len(), 3);
    assert_ne!(view.save_error, "");
}

#[test]
fn a_delete_writes_at_once_and_keeps_the_draft_of_another_workout() {
    let mut rig = rig();
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::RenameWorkout(1, "B2".to_owned()));
    rig.ui(UiIntent::DeleteWorkout(0));
    let stored = saves(&rig);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0][0].name, "B", "the stored list, not the draft");
    let view = rig.view().workouts;
    assert_eq!(
        (view.selected_index, view.selected_name.as_str()),
        (0, "B2")
    );
    assert!(view.dirty);
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(saves(&rig)[1][0].name, "B2");
}

// --- a workout started without a treadmill stays on offer ---------------------------------

#[test]
fn start_without_a_treadmill_keeps_the_workout_on_offer_until_it_starts() {
    let mut rig = rig();
    assert_eq!(rig.view().workouts.wanted_name, "");
    rig.ui(UiIntent::StartSelected);
    assert_eq!(rig.view().nav.page, Page::Devices);
    assert_eq!(rig.view().workouts.wanted_name, "A");
    // Connecting alone starts nothing: the offer waits for the user's tap.
    rig.connect();
    assert_eq!(rig.view().workouts.wanted_name, "A");
    assert!(!rig.view().notices.start_confirm.visible);
    // The tap opens the start sheet, as Start on the Workouts page does; the offer is used up.
    rig.ui(UiIntent::StartSelected);
    assert!(rig.view().notices.start_confirm.visible);
    assert_eq!(rig.view().workouts.wanted_name, "");
}

#[test]
fn the_offered_workout_can_be_cancelled_or_replaced_by_a_free_run() {
    let mut rig = rig();
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::CancelWantedStart);
    assert_eq!(rig.view().workouts.wanted_name, "");
    // Cancelling with nothing on offer changes nothing.
    rig.ui(UiIntent::CancelWantedStart);
    assert_eq!(rig.view().workouts.wanted_name, "");

    rig.ui(UiIntent::StartSelected);
    assert_eq!(rig.view().workouts.wanted_name, "A");
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    assert_eq!(rig.view().workouts.wanted_name, "");
}

#[test]
fn start_with_a_treadmill_connected_offers_nothing() {
    let mut rig = rig();
    rig.connect();
    rig.ui(UiIntent::StartSelected);
    assert!(rig.view().notices.start_confirm.visible);
    assert_eq!(rig.view().workouts.wanted_name, "");
}
