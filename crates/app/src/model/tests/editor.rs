//! The workout list and editor through the model: names, delete and undo, edits, paste, what is
//! stored, and that a running workout never changes under the editor.

use std::time::Duration;

use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target, Workout, WorkoutId};
use fennecpace_sim::SimConfig;

use super::Rig;
use crate::model::settings::Settings;
use crate::model::toasts::UNDO_LIFETIME;
use crate::model::types::Units;
use crate::model::view::{self, EditorField, EditorRowKind, RunMode, TargetMode};
use crate::model::workouts::NAME_REQUIRED;
use crate::model::{App, Command, UiIntent};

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

/// A rig whose model starts with these saved workouts.
fn rig_with(list: Vec<Workout>) -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(
        super::agreed(Settings::default()),
        Some("simulated-treadmill"),
    )
    .with_workouts(list);
    rig
}

/// The workouts stored by the last save command.
fn last_save(rig: &Rig) -> Option<Vec<Workout>> {
    rig.commands.iter().rev().find_map(|c| match c {
        Command::SaveWorkouts(list) => Some(list.clone()),
        _ => None,
    })
}

fn saves(rig: &Rig) -> usize {
    rig.commands
        .iter()
        .filter(|c| matches!(c, Command::SaveWorkouts(_)))
        .count()
}

fn names(rig: &Rig) -> Vec<String> {
    rig.view()
        .workouts
        .workouts
        .iter()
        .map(|w| w.name.clone())
        .collect()
}

fn field(block: i32, step: i32, field: EditorField, text: &str) -> UiIntent {
    UiIntent::SetField {
        block,
        step,
        field,
        text: text.to_owned(),
    }
}

#[test]
fn saved_workouts_are_listed_alone_and_the_first_is_selected() {
    let rig = rig_with(vec![saved(0x100, "Mine"), saved(0x101, "Other")]);
    let view = rig.view().workouts;
    assert_eq!(view.workouts.len(), 2, "no templates until asked for");
    assert!(!view.templates_shown);
    assert_eq!(view.selected_index, 0);
    assert_eq!(view.selected_name, "Mine");
    assert!(!view.selected_builtin);
    assert_eq!(view.workouts[0].id, "00000000000000000000000000000100");
    assert!(!view.workouts[1].builtin);
}

#[test]
fn fresh_install_lists_nothing_and_selects_nothing() {
    let mut rig = Rig::new(SimConfig::full_control());
    let view = rig.view().workouts;
    assert!(view.workouts.is_empty());
    assert_eq!(view.selected_index, -1);
    assert_eq!(view.selected_name, "");
    assert!(view.editor_rows.is_empty());
    assert!(!view.can_start);
    // Start with nothing selected opens nothing.
    rig.ui(UiIntent::StartSelected);
    assert!(!rig.view().notices.start_confirm.visible);
    assert_eq!(saves(&rig), 0);
}

#[test]
fn shown_templates_follow_the_saved_ones_and_the_first_is_selected() {
    let mut rig = rig_with(vec![saved(0x100, "Mine"), saved(0x101, "Other")]);
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::ShowTemplates(true));
    let view = rig.view().workouts;
    assert!(view.templates_shown);
    assert_eq!(view.workouts.len(), 24);
    assert!(view.workouts[2].builtin);
    assert_eq!(view.workouts[2].id, "reference");
    assert_eq!(view.selected_index, 2);
    // Showing again changes nothing.
    rig.ui(UiIntent::SelectWorkout(4));
    rig.ui(UiIntent::ShowTemplates(true));
    assert_eq!(rig.view().workouts.selected_index, 4);
    assert_eq!(saves(&rig), 0, "showing is not stored");
}

#[test]
fn hiding_templates_moves_a_template_selection_to_the_first_saved() {
    let mut rig = rig_with(vec![saved(0x100, "Mine"), saved(0x101, "Other")]);
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::ShowTemplates(false));
    let view = rig.view().workouts;
    assert_eq!(view.workouts.len(), 2);
    assert_eq!(
        (view.selected_index, view.selected_name.as_str()),
        (0, "Mine")
    );
}

#[test]
fn hiding_templates_keeps_a_saved_selection() {
    let mut rig = rig_with(vec![saved(0x100, "Mine"), saved(0x101, "Other")]);
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::ShowTemplates(false));
    assert_eq!(rig.view().workouts.selected_name, "Other");
}

#[test]
fn hiding_templates_without_saved_workouts_selects_nothing() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::ShowTemplates(false));
    let view = rig.view().workouts;
    assert!(view.workouts.is_empty());
    assert_eq!(view.selected_index, -1);
}

#[test]
fn without_saved_workouts_showing_templates_selects_the_first() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ShowTemplates(true));
    let view = rig.view().workouts;
    assert_eq!(view.selected_index, 0);
    assert!(view.selected_builtin);
    assert_eq!(view.selected_name, "Anaerobic intervals");
    assert!(view.can_start, "within the default cap");
    assert_eq!(view.cap_message, "");
    assert_eq!(
        view.shorthand,
        "15:00@7:30 + 10x(0:40@5:30 + 3:00@9:00) + 10:00@7:30"
    );
}

#[test]
fn every_edit_of_a_template_is_ignored() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ShowTemplates(true));
    let before = rig.view();
    for intent in [
        UiIntent::RenameWorkout(0, "Mine".to_owned()),
        UiIntent::DeleteWorkout(0),
        UiIntent::AddStep,
        UiIntent::AddRepeat,
        UiIntent::AddStepToRepeat(1),
        UiIntent::SplitRounds(1),
        UiIntent::SuggestInclines,
        UiIntent::RemoveRow { block: 0, step: -1 },
        UiIntent::MoveRow {
            block: 1,
            step: -1,
            delta: 1,
        },
        UiIntent::SetStepKind {
            block: 0,
            step: -1,
            kind: view::StepKind::Other,
        },
        UiIntent::SetStepEnd {
            block: 0,
            step: -1,
            end: view::StepEnd::Open,
        },
        UiIntent::SetTargetMode {
            block: 0,
            step: -1,
            mode: TargetMode::Keep,
        },
        field(0, -1, EditorField::End, "junk"),
        field(1, -1, EditorField::RepeatCount, "0"),
        UiIntent::SetSkipLastRecovery(1, false),
    ] {
        rig.ui(intent.clone());
        assert_eq!(rig.view(), before, "{intent:?} changed a template");
    }
    assert_eq!(saves(&rig), 0);
}

#[test]
fn new_workouts_get_unique_names_and_one_default_step() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::NewWorkout);
    assert_eq!(saves(&rig), 0, "a new workout is a draft");
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::NewWorkout);
    let view = rig.view().workouts;
    assert_eq!(view.workouts[0].name, "New workout");
    assert_eq!(view.workouts[1].name, "New workout #2");
    assert_eq!(view.selected_index, 1);
    assert_eq!(view.editor_rows.len(), 1);
    let row = &view.editor_rows[0];
    assert_eq!(row.step_kind, view::StepKind::Work);
    assert_eq!(row.end_text, "5:00");
    assert_eq!(row.target, TargetMode::Keep);
    assert_eq!(row.incline_text, "");
    assert!(view.can_start);
    assert!(view.selected_new && view.dirty && view.can_save);
    assert_eq!(last_save(&rig).map(|l| l.len()), Some(1));
}

#[test]
fn duplicate_copies_a_template_under_its_name_and_hides_the_templates() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::DuplicateWorkout(1));
    assert!(!rig.view().workouts.templates_shown);
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::ShowTemplates(true));
    // Index 2 is the template again (one saved workout in front of it now).
    rig.ui(UiIntent::DuplicateWorkout(2));
    let view = rig.view().workouts;
    assert_eq!(view.workouts.len(), 2);
    assert_eq!(view.workouts[0].name, "5 × 1 km");
    assert_eq!(view.workouts[1].name, "5 × 1 km #2");
    assert_eq!(view.selected_index, 1);
    assert!(!view.selected_builtin);
    rig.ui(UiIntent::SaveWorkout);
    let list = last_save(&rig).unwrap();
    assert_eq!(list.len(), 2);
    assert_ne!(list[0].id, list[1].id);
}

#[test]
fn rename_trims_cuts_and_allows_duplicates() {
    let mut rig = rig_with(vec![saved(0x100, "A"), saved(0x101, "B")]);
    rig.ui(UiIntent::RenameWorkout(1, "C".to_owned()));
    assert_eq!(names(&rig)[1], "B", "only the selected workout is renamed");
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::RenameWorkout(1, "  A  ".to_owned()));
    assert_eq!(
        names(&rig)[1],
        "A",
        "trimmed; the same name twice is allowed"
    );
    assert_eq!(saves(&rig), 0, "renaming is part of the draft");
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::SelectWorkout(0));
    let long = "ü".repeat(61);
    rig.ui(UiIntent::RenameWorkout(0, long));
    assert_eq!(names(&rig)[0], "ü".repeat(60));
    rig.ui(UiIntent::RenameWorkout(0, "x".repeat(60)));
    assert_eq!(names(&rig)[0], "x".repeat(60), "60 characters are kept");
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(saves(&rig), 2);
    let stored = last_save(&rig).unwrap();
    assert_eq!(
        (stored[0].name.as_str(), stored[1].name.as_str()),
        ("x".repeat(60).as_str(), "A")
    );
}

#[test]
fn empty_name_is_refused_with_a_message() {
    let mut rig = rig_with(vec![saved(0x100, "Mine")]);
    rig.ui(UiIntent::RenameWorkout(0, "   ".to_owned()));
    let view = rig.view().workouts;
    assert_eq!(view.workouts[0].name, "Mine");
    assert_eq!(view.name_error, NAME_REQUIRED);
    assert_eq!(saves(&rig), 0);
    rig.ui(UiIntent::RenameWorkout(0, "Fine".to_owned()));
    assert_eq!(rig.view().workouts.name_error, "");
}

#[test]
fn delete_saves_at_once_and_undo_restores_at_the_old_place() {
    let mut rig = rig_with(vec![
        saved(0x100, "A"),
        saved(0x101, "B"),
        saved(0x102, "C"),
    ]);
    rig.ui(UiIntent::DeleteWorkout(1));
    let view = rig.view().workouts;
    assert_eq!(view.undo_text, "Deleted “B”");
    assert_eq!(last_save(&rig).map(|l| l.len()), Some(2));
    rig.ui(UiIntent::UndoDelete);
    let view = rig.view().workouts;
    assert_eq!(&names(&rig)[..3], ["A", "B", "C"]);
    assert_eq!(view.selected_index, 1);
    assert_eq!(view.undo_text, "");
    assert_eq!(last_save(&rig).map(|l| l.len()), Some(3));
    // Nothing more to undo.
    let before = saves(&rig);
    rig.ui(UiIntent::UndoDelete);
    assert_eq!(saves(&rig), before);
}

#[test]
fn a_new_delete_replaces_the_undo_and_dismiss_clears_it() {
    let mut rig = rig_with(vec![saved(0x100, "A"), saved(0x101, "B")]);
    rig.ui(UiIntent::DeleteWorkout(0));
    rig.ui(UiIntent::DeleteWorkout(0));
    assert_eq!(rig.view().workouts.undo_text, "Deleted “B”");
    rig.ui(UiIntent::UndoDelete);
    assert_eq!(names(&rig), ["B"]);
    rig.ui(UiIntent::DeleteWorkout(0));
    rig.ui(UiIntent::DismissUndo);
    assert_eq!(rig.view().workouts.undo_text, "");
    rig.ui(UiIntent::UndoDelete);
    assert!(names(&rig).is_empty());
}

#[test]
fn the_undo_of_a_deleted_workout_goes_by_itself() {
    let mut rig = rig_with(vec![saved(0x100, "A"), saved(0x101, "B")]);
    let short = Duration::from_millis(100);
    rig.ui(UiIntent::DeleteWorkout(0));
    rig.advance(UNDO_LIFETIME.saturating_sub(short));
    assert_eq!(rig.view().workouts.undo_text, "Deleted “A”");
    // The next delete starts its own time.
    rig.ui(UiIntent::DeleteWorkout(0));
    rig.advance(UNDO_LIFETIME.saturating_sub(short));
    assert_eq!(rig.view().workouts.undo_text, "Deleted “B”");
    rig.advance(short);
    assert_eq!(rig.view().workouts.undo_text, "");
    rig.ui(UiIntent::UndoDelete);
    assert!(names(&rig).is_empty());
}

#[test]
fn templates_cannot_be_deleted() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::DeleteWorkout(0));
    rig.ui(UiIntent::DeleteWorkout(21));
    rig.ui(UiIntent::DeleteWorkout(22));
    rig.ui(UiIntent::DeleteWorkout(-1));
    assert_eq!(names(&rig).len(), 22);
    assert_eq!(rig.view().workouts.undo_text, "");
}

#[test]
fn deleting_the_selection_moves_to_the_same_index_if_saved() {
    let mut rig = rig_with(vec![
        saved(0x100, "A"),
        saved(0x101, "B"),
        saved(0x102, "C"),
    ]);
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::DeleteWorkout(1));
    let view = rig.view().workouts;
    assert_eq!((view.selected_index, view.selected_name.as_str()), (1, "C"));
}

#[test]
fn deleting_the_last_saved_selection_moves_to_the_previous_saved() {
    let mut rig = rig_with(vec![saved(0x100, "A"), saved(0x101, "B")]);
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::DeleteWorkout(1));
    let view = rig.view().workouts;
    assert_eq!((view.selected_index, view.selected_name.as_str()), (0, "A"));
}

#[test]
fn deleting_the_only_saved_workout_selects_nothing() {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    rig.ui(UiIntent::DeleteWorkout(0));
    let view = rig.view().workouts;
    assert!(view.workouts.is_empty());
    assert_eq!(view.selected_index, -1);
    assert_eq!(view.selected_name, "");
}

#[test]
fn deleting_the_only_saved_workout_with_templates_shown_selects_the_first_template() {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::DeleteWorkout(0));
    let view = rig.view().workouts;
    assert_eq!(view.selected_index, 0);
    assert!(view.selected_builtin);
    assert_eq!(view.selected_name, "Anaerobic intervals");
}

#[test]
fn deleting_another_workout_keeps_the_selection_on_its_workout() {
    let mut rig = rig_with(vec![saved(0x100, "A"), saved(0x101, "B")]);
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::DeleteWorkout(0));
    let view = rig.view().workouts;
    assert_eq!((view.selected_index, view.selected_name.as_str()), (0, "B"));
}

#[test]
fn refused_field_edit_keeps_the_step_and_marks_the_row_until_fixed() {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    let saves_before = saves(&rig);
    rig.ui(field(0, -1, EditorField::End, "five minutes"));
    let row = &rig.view().workouts.editor_rows[0];
    assert_eq!(row.end_text, "1:00", "unchanged");
    assert!(row.error.starts_with("End:"), "{}", row.error);
    assert_eq!(saves(&rig), saves_before);
    rig.ui(field(0, -1, EditorField::End, "2:30"));
    let row = &rig.view().workouts.editor_rows[0];
    assert_eq!(row.end_text, "2:30");
    assert_eq!(row.error, "");
    assert_eq!(saves(&rig), saves_before, "edits change the draft only");
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(saves(&rig), saves_before + 1);
}

#[test]
fn selection_change_clears_a_field_error() {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    rig.ui(field(0, -1, EditorField::Incline, "steep"));
    assert!(
        rig.view().workouts.editor_rows[0]
            .error
            .starts_with("Incline:")
    );
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::SelectWorkout(0));
    assert_eq!(rig.view().workouts.editor_rows[0].error, "");
}

#[test]
fn edits_through_intents_reach_the_rows_in_display_units() {
    let settings = Settings {
        units: Units::Imperial,
        ..Settings::default()
    };
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(super::agreed(settings), None).with_workouts(vec![saved(0x100, "A")]);
    rig.ui(UiIntent::SetTargetMode {
        block: 0,
        step: -1,
        mode: TargetMode::Speed,
    });
    let row = &rig.view().workouts.editor_rows[0];
    // 10.0 km/h is 6.21 mph.
    assert_eq!(row.target_text, "6.21");
    rig.ui(field(0, -1, EditorField::Target, "6"));
    let row = &rig.view().workouts.editor_rows[0];
    assert_eq!(row.target_text, "6");
    assert_eq!(row.belt_speed, 966, "6 mph = 9.66 km/h");
    rig.ui(UiIntent::SetStepEnd {
        block: 0,
        step: -1,
        end: view::StepEnd::Distance,
    });
    rig.ui(field(0, -1, EditorField::End, "1 mi"));
    assert_eq!(rig.view().workouts.editor_rows[0].end_text, "1.609 km");
    rig.ui(UiIntent::SetStepKind {
        block: 0,
        step: -1,
        kind: view::StepKind::Cooldown,
    });
    rig.ui(field(0, -1, EditorField::Note, "  easy  "));
    let row = &rig.view().workouts.editor_rows[0];
    assert_eq!(row.step_kind, view::StepKind::Cooldown);
    assert_eq!(row.note, "easy");
}

/// The repeat count's stepper, typed: the editor with one repeat group, and its count after
/// `text` is typed.
fn typed_count(text: &str) -> i32 {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    rig.ui(UiIntent::AddRepeat);
    rig.ui(field(1, -1, EditorField::RepeatCount, text));
    let rows = rig.view().workouts.editor_rows;
    assert_eq!(rows[1].kind, EditorRowKind::Repeat);
    assert_eq!(rows[1].error, "", "a typed count never shows an error");
    rows[1].repeat_count
}

#[test]
fn a_typed_repeat_count_is_taken() {
    assert_eq!(typed_count("6"), 6);
}

#[test]
fn a_typed_repeat_count_of_one_is_taken() {
    assert_eq!(typed_count("1"), 1);
}

#[test]
fn a_typed_repeat_count_of_zero_holds_at_one() {
    assert_eq!(typed_count("0"), 1);
}

#[test]
fn a_typed_repeat_count_of_65535_is_taken() {
    assert_eq!(typed_count("65535"), 65535);
}

#[test]
fn a_typed_repeat_count_one_past_65535_holds_at_it() {
    assert_eq!(typed_count("65536"), 65535);
}

#[test]
fn a_typed_repeat_count_too_long_for_any_number_holds_at_65535() {
    assert_eq!(typed_count(&"9".repeat(40)), 65535);
}

#[test]
fn a_typed_repeat_count_with_decimals_rounds_to_whole_rounds() {
    assert_eq!(typed_count("2,5"), 3);
    assert_eq!(typed_count("2.4"), 2);
}

#[test]
fn a_typed_repeat_count_without_a_number_keeps_the_count() {
    assert_eq!(typed_count(""), 4);
    assert_eq!(typed_count("four"), 4);
}

#[test]
fn repeat_groups_are_edited_from_their_header() {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    rig.ui(UiIntent::AddRepeat);
    rig.ui(UiIntent::AddStepToRepeat(1));
    rig.ui(field(1, -1, EditorField::RepeatCount, "6"));
    rig.ui(UiIntent::SetSkipLastRecovery(1, false));
    let rows = rig.view().workouts.editor_rows;
    assert_eq!(
        (rows[1].repeat_count, rows[1].skip_last_recovery),
        (6, false)
    );
    assert_eq!(rows[1].error, "");
    assert_eq!(rows.len(), 5, "step, header, three group steps");
    // Removing the header removes the group.
    rig.ui(UiIntent::RemoveRow { block: 1, step: -1 });
    assert_eq!(rig.view().workouts.editor_rows.len(), 1);
}

#[test]
fn an_empty_workout_cannot_start() {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    rig.ui(UiIntent::RemoveRow { block: 0, step: -1 });
    let view = rig.view().workouts;
    assert!(view.editor_rows.is_empty());
    assert!(!view.can_start);
    assert!(view.dirty);
    assert!(!view.can_save, "an empty workout cannot be saved");
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(saves(&rig), 0);
}

#[test]
fn moves_reach_the_stored_workout() {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    rig.ui(UiIntent::AddRepeat);
    rig.ui(UiIntent::MoveRow {
        block: 1,
        step: 0,
        delta: -1,
    });
    let rows = rig.view().workouts.editor_rows;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[1].kind, EditorRowKind::Step);
    assert!(!rows[1].in_repeat, "the first group step left the group");
    rig.ui(UiIntent::SaveWorkout);
    let stored = last_save(&rig).unwrap();
    assert_eq!(stored[0].blocks.len(), 3);
}

#[test]
fn paste_on_a_saved_workout_replaces_its_steps_and_keeps_the_name() {
    let mut rig = rig_with(vec![saved(0x100, "Mine")]);
    rig.ui(UiIntent::PasteApply("10:00@6:00 + 5:00@keep".to_owned()));
    let view = rig.view().workouts;
    assert_eq!(view.selected_name, "Mine");
    assert_eq!(view.shorthand, "10:00@6:00 + 5:00@keep");
    assert_eq!(view.workouts.len(), 1, "no new workout");
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(last_save(&rig).map(|l| l[0].blocks.len()), Some(2));
}

#[test]
fn empty_paste_is_no_error_and_does_nothing() {
    let mut rig = rig_with(vec![saved(0x100, "Mine")]);
    rig.ui(UiIntent::PasteEdited("bad".to_owned()));
    assert_ne!(rig.view().workouts.paste_error, "");
    rig.ui(UiIntent::PasteEdited("   ".to_owned()));
    assert_eq!(rig.view().workouts.paste_error, "");
    let before = rig.view();
    rig.ui(UiIntent::PasteApply(String::new()));
    assert_eq!(rig.view(), before);
    assert_eq!(saves(&rig), 0);
}

#[test]
fn paste_with_nothing_selected_makes_a_new_workout() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::PasteApply("10:00@6:00".to_owned()));
    let view = rig.view().workouts;
    assert_eq!(names(&rig), ["Pasted workout"]);
    assert_eq!(view.selected_index, 0);
    assert_eq!(saves(&rig), 0);
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(last_save(&rig).map(|l| l.len()), Some(1));
}

#[test]
fn invalid_paste_is_not_applied() {
    let mut rig = rig_with(vec![saved(0x100, "Mine")]);
    let before = rig.view().workouts.editor_rows;
    rig.ui(UiIntent::PasteApply("5:00@".to_owned()));
    let view = rig.view().workouts;
    assert!(
        view.paste_error.starts_with("Expected"),
        "{}",
        view.paste_error
    );
    assert_eq!(view.editor_rows, before);
    assert_eq!(saves(&rig), 0);
}

#[test]
fn only_saved_workouts_are_stored() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::NewWorkout);
    rig.ui(UiIntent::SaveWorkout);
    let list = last_save(&rig).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "New workout");
}

/// Connected with a saved one-step workout (8 km/h for 10 minutes) running and confirmed.
fn running_saved() -> Rig {
    let mut list = vec![saved(0x100, "Steady")];
    list[0].blocks = vec![Block::Step(Step::new(
        StepKind::Work,
        StepEnd::Time(Duration::from_secs(600)),
        Target::Speed(fennecpace_core::units::Speed::from_centi_kmh(800)),
    ))];
    let mut rig = rig_with(list);
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(Duration::from_secs(5));
    assert_eq!(rig.view().run.mode, RunMode::Workout);
    rig
}

#[test]
fn editing_the_running_workout_does_not_change_the_run() {
    let mut rig = running_saved();
    rig.ui(field(0, -1, EditorField::Target, "11"));
    rig.ui(field(0, -1, EditorField::End, "1:00"));
    rig.ui(UiIntent::AddStep);
    assert_eq!(rig.view().workouts.editor_rows.len(), 2);
    rig.advance(Duration::from_secs(60));
    let run = rig.view().run;
    assert_eq!(run.steps.len(), 1);
    assert_eq!(run.steps[0].speed, 800);
    assert_eq!(run.steps[0].duration_s, 600);
    assert_eq!(rig.sim_target(), 800);
}

#[test]
fn deleting_the_running_workout_does_not_end_the_run() {
    let mut rig = running_saved();
    rig.ui(UiIntent::DeleteWorkout(0));
    rig.advance(Duration::from_secs(60));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::Workout);
    assert_eq!(view.run.workout.name, "Steady");
    assert_eq!(view.run.steps.len(), 1);
    assert_eq!(rig.sim_target(), 800);
}

#[test]
fn the_users_sets_workout_pastes_as_a_group_in_a_group_and_comes_back_as_typed() {
    let text = "10:00@5:35 + 3x(4x(0:40@3:45 + 3:00@6:45) + 5:00@6:45) + 10:00@5:35";
    let mut rig = rig_with(vec![saved(0x100, "Sets")]);
    rig.ui(UiIntent::PasteEdited(text.to_owned()));
    assert_eq!(rig.view().workouts.paste_error, "");
    rig.ui(UiIntent::PasteApply(text.to_owned()));
    let view = rig.view().workouts;
    assert_eq!(view.shorthand, text);
    let shape: Vec<_> = view
        .editor_rows
        .iter()
        .map(|r| (r.kind, r.outer, r.in_outer, r.in_repeat, r.repeat_count))
        .collect();
    use EditorRowKind::{Repeat, Step};
    assert_eq!(
        shape,
        [
            (Step, false, false, false, 0),
            (Repeat, true, false, false, 3),
            (Repeat, false, true, false, 4),
            (Step, false, true, true, 0),
            (Step, false, true, true, 0),
            (Step, false, true, false, 0),
            (Step, false, false, false, 0),
        ]
    );
    // 10:00 + 3 × (4 × 0:40 + 3 × 3:00) + 2 × 5:00 + 10:00: the last recoveries are skipped.
    assert_eq!(view.selected_duration_s, 600 + 3 * (160 + 540) + 600 + 600);
    rig.ui(UiIntent::SaveWorkout);
    let stored = last_save(&rig).unwrap();
    assert_eq!(stored[0].blocks.len(), 3);
    assert!(matches!(&stored[0].blocks[1], Block::Outer(o) if o.blocks.len() == 2));
}

#[test]
fn a_third_level_of_groups_is_refused_in_a_paste() {
    let mut rig = rig_with(vec![saved(0x100, "Mine")]);
    rig.ui(UiIntent::PasteEdited("2x(2x(2x(1:00@5:00)))".to_owned()));
    assert_eq!(
        rig.view().workouts.paste_error,
        "Repeat groups nest 2 levels only, at position 6."
    );
}

#[test]
fn repeat_in_repeat_builds_sets_from_the_headers() {
    let mut rig = rig_with(vec![saved(0x100, "A")]);
    rig.ui(UiIntent::AddRepeat);
    // On the group: it goes into a new outer group of 2 rounds.
    rig.ui(UiIntent::AddRepeatToRepeat(1));
    let rows = rig.view().workouts.editor_rows;
    assert!(rows[1].outer && rows[1].repeat_count == 2);
    assert!(rows[2].in_outer && rows[2].kind == EditorRowKind::Repeat);
    let (outer, inner) = (rows[1].block, rows[2].block);
    assert_ne!(outer, inner);
    // The rest between the rounds, the rounds, and a step for the group inside.
    rig.ui(UiIntent::AddStepToRepeat(outer));
    rig.ui(field(outer, -1, EditorField::RepeatCount, "3"));
    rig.ui(UiIntent::SetSkipLastRecovery(outer, false));
    rig.ui(field(inner, -1, EditorField::RepeatCount, "5"));
    rig.ui(UiIntent::AddStepToRepeat(inner));
    let rows = rig.view().workouts.editor_rows;
    assert_eq!(rows.len(), 7, "step, outer, inner, three steps, rest");
    assert_eq!(
        (rows[1].repeat_count, rows[1].skip_last_recovery),
        (3, false)
    );
    assert_eq!(
        (rows[2].repeat_count, rows[2].skip_last_recovery),
        (5, true)
    );
    assert_eq!(rows[6].step_kind, view::StepKind::Recover);
    // A field of a step in the group inside.
    rig.ui(field(rows[4].block, rows[4].step, EditorField::End, "2:00"));
    assert_eq!(rig.view().workouts.editor_rows[4].end_text, "2:00");
    // On a group that is in a group already: nothing.
    let before = rig.view().workouts.editor_rows;
    rig.ui(UiIntent::AddRepeatToRepeat(inner));
    assert_eq!(rig.view().workouts.editor_rows, before);
    // On the outer group: one more group inside it.
    rig.ui(UiIntent::AddRepeatToRepeat(outer));
    assert_eq!(rig.view().workouts.editor_rows.len(), 10);
    rig.ui(UiIntent::SaveWorkout);
    let stored = last_save(&rig).unwrap();
    assert!(matches!(
        &stored[0].blocks[1],
        Block::Outer(o) if o.count.get() == 3 && !o.skip_last_recovery && o.blocks.len() == 3
    ));
    // Removing the outer header removes all of it.
    rig.ui(UiIntent::RemoveRow {
        block: outer,
        step: -1,
    });
    assert_eq!(rig.view().workouts.editor_rows.len(), 1);
}
