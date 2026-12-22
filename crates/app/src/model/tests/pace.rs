//! Pace zones (feature `pace-zones`): the Pace tab's intents, the workouts that run at the
//! zones, and what the feature being off means. Run on the simulator (0.1 to 20.0 km/h).

use fennecpace_core::units::{Pace, Speed};
use fennecpace_core::workout::model::{Block, Step, Target, Workout};
use fennecpace_core::workout::zones::{ZoneKey, ZoneRef, default_range};
use fennecpace_sim::SimConfig;

use super::{Rig, rig_with, secs, speed_writes};
use crate::model::pace_zones::{MAX_CUSTOM_ZONES, PaceZones};
use crate::model::settings::Settings;
use crate::model::types::{PaceAction, Units};
use crate::model::view::{EditorField, RunMode, TargetMode};
use crate::model::{Command, Input, UiIntent};

const TEMPO: i32 = 3;
const INTERVAL: i32 = 5;

fn pace(rig: &mut Rig, action: PaceAction, index: i32, steps: i32, text: &str) {
    rig.ui(UiIntent::PaceZone(action, index, steps, text.to_owned()));
}

fn steps(workout: &Workout) -> Vec<&Step> {
    workout.steps()
}

/// The speeds the steps of template `key` have for `zone`, 0.01 km/h.
fn template_speeds(rig: &Rig, key: &str, zone: ZoneKey) -> Vec<u16> {
    let entry = rig
        .app
        .catalogue()
        .entries()
        .find(|e| e.key == key)
        .expect("a template");
    steps(entry.workout)
        .iter()
        .filter_map(|step| match step.target {
            Target::Zone { zone: asked, speed } if asked == ZoneRef::Builtin(zone) => {
                Some(speed.centi_kmh())
            }
            _ => None,
        })
        .collect()
}

fn stored_settings(rig: &Rig) -> Option<Settings> {
    rig.commands.iter().rev().find_map(|c| match c {
        Command::SaveSettings(s) => Some(s.clone()),
        _ => None,
    })
}

fn stored_workouts(rig: &Rig) -> Option<Vec<Workout>> {
    rig.commands.iter().rev().find_map(|c| match c {
        Command::SaveWorkouts(w) => Some(w.clone()),
        _ => None,
    })
}

fn mid(key: ZoneKey) -> u16 {
    default_range(key).mid_speed().centi_kmh()
}

#[test]
fn a_fresh_install_shows_the_slow_default_zones_and_no_threshold() {
    let rig = Rig::new(SimConfig::full_control());
    let view = rig.view().settings;
    assert!(
        view.pace_zones_on,
        "a preview feature: on unless switched off"
    );
    assert_eq!(view.pace_zones.len(), 8);
    assert_eq!(view.pace_zones[3].name, "Tempo");
    assert_eq!(view.pace_zones[3].range, "6:00–7:00 /km");
    assert!(view.pace_zones.iter().all(|z| z.builtin && !z.can_reset));
    assert!(view.pace_zones.iter().all(|z| z.suggested.is_empty()));
    assert!(view.pace_can_add);
    assert_eq!(view.threshold_pace, "");
    assert_eq!(view.threshold_hr, 0);
    assert!(view.hr_suggestion.is_empty());
    assert_eq!(view.hr_suggestion_note, "");
    assert_eq!(rig.view().workouts.zone_names.len(), 8);
    // The editor shows each zone's pace range beside its name: the Pace tab's own words.
    let workouts = rig.view().workouts;
    assert_eq!(workouts.zone_ranges.len(), workouts.zone_names.len());
    assert_eq!(workouts.zone_names[3], "Tempo");
    assert_eq!(workouts.zone_ranges[3], "6:00–7:00 /km");
    let rows: Vec<String> = view.pace_zones.iter().map(|z| z.range.clone()).collect();
    assert_eq!(workouts.zone_ranges, rows);
}

#[test]
fn editing_a_zone_stores_it_and_changes_the_templates_that_use_it() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ShowTemplates(true));
    assert_eq!(
        template_speeds(&rig, "tempo-run", ZoneKey::Tempo),
        [mid(ZoneKey::Tempo)]
    );
    // Tempo 6:00–7:00 becomes 5:00–6:00: four presses of minus on the fast end... twelve of
    // 5 s each, then the slow end typed.
    pace(&mut rig, PaceAction::FastStep, TEMPO, -12, "");
    pace(&mut rig, PaceAction::SlowTyped, TEMPO, 0, "6:00");
    let view = rig.view().settings;
    assert_eq!(view.pace_zones[3].range, "5:00–6:00 /km");
    assert!(view.pace_zones[3].can_reset);
    assert_eq!(view.pace_error, "");
    let stored = stored_settings(&rig).expect("stored");
    assert_eq!(
        stored.pace_zones.speed_of(ZoneRef::Builtin(ZoneKey::Tempo)),
        Some(Speed::from_centi_kmh(1100)),
        "the middle of 10.0 and 12.0 km/h"
    );
    assert_eq!(template_speeds(&rig, "tempo-run", ZoneKey::Tempo), [1100]);
    // Reset puts the default range and name back.
    pace(&mut rig, PaceAction::Rename, TEMPO, 0, "Comfortably hard");
    assert_eq!(rig.view().settings.pace_zones[3].name, "Comfortably hard");
    assert_eq!(rig.view().workouts.zone_names[3], "Comfortably hard");
    pace(&mut rig, PaceAction::Reset, TEMPO, 0, "");
    let view = rig.view().settings;
    assert_eq!(view.pace_zones[3].name, "Tempo");
    assert_eq!(view.pace_zones[3].range, "6:00–7:00 /km");
    assert_eq!(
        template_speeds(&rig, "tempo-run", ZoneKey::Tempo),
        [mid(ZoneKey::Tempo)]
    );
}

#[test]
fn a_pace_that_cannot_be_read_is_refused_with_a_sentence_and_changes_nothing() {
    let mut rig = Rig::new(SimConfig::full_control());
    let before = rig.view().settings.pace_zones;
    pace(&mut rig, PaceAction::FastTyped, TEMPO, 0, "fast");
    let view = rig.view().settings;
    assert_eq!(view.pace_zones, before);
    assert_eq!(
        view.pace_error,
        "Pace: type minutes and seconds, for example 5:30, 5.30 or 530."
    );
    assert!(stored_settings(&rig).is_none(), "nothing stored");
    // The next good edit clears the sentence.
    pace(&mut rig, PaceAction::FastTyped, TEMPO, 0, "5:50");
    assert_eq!(rig.view().settings.pace_error, "");
    assert_eq!(rig.view().settings.pace_zones[3].fast, "5:50");
}

#[test]
fn own_zones_are_added_up_to_the_limit_and_only_they_are_deleted() {
    let mut rig = Rig::new(SimConfig::full_control());
    for _ in 0..MAX_CUSTOM_ZONES {
        assert!(rig.view().settings.pace_can_add);
        pace(&mut rig, PaceAction::Add, 0, 0, "");
    }
    let view = rig.view().settings;
    assert_eq!(view.pace_zones.len(), 8 + MAX_CUSTOM_ZONES);
    assert!(!view.pace_can_add, "at the limit");
    assert_eq!(view.pace_zones[8].name, "My zone 1");
    assert!(!view.pace_zones[8].builtin);
    // One past the limit adds nothing.
    pace(&mut rig, PaceAction::Add, 0, 0, "");
    assert_eq!(rig.view().settings.pace_zones.len(), 8 + MAX_CUSTOM_ZONES);
    // A built-in zone is not deleted; an own one is; an index outside the list does nothing.
    pace(&mut rig, PaceAction::Delete, TEMPO, 0, "");
    pace(&mut rig, PaceAction::Delete, 99, 0, "");
    pace(&mut rig, PaceAction::Delete, -1, 0, "");
    assert_eq!(rig.view().settings.pace_zones.len(), 8 + MAX_CUSTOM_ZONES);
    pace(&mut rig, PaceAction::Delete, 8, 0, "");
    let view = rig.view().settings;
    assert_eq!(view.pace_zones.len(), 7 + MAX_CUSTOM_ZONES);
    assert_eq!(view.pace_zones[8].name, "My zone 2");
    assert!(view.pace_can_add);
}

#[test]
fn a_zone_is_not_deleted_while_a_workout_is_being_saved() {
    let mut rig = Rig::new(SimConfig::full_control());
    pace(&mut rig, PaceAction::Add, 0, 0, "");
    rig.ui(UiIntent::NewWorkout);
    let _unanswered = rig.app.handle(Input::Ui(UiIntent::SaveWorkout));
    pace(&mut rig, PaceAction::Delete, 8, 0, "");
    let view = rig.view().settings;
    assert_eq!(view.pace_zones.len(), 9);
    assert_ne!(view.pace_error, "");
    rig.input(Input::WorkoutsSaved(Ok(())));
    pace(&mut rig, PaceAction::Delete, 8, 0, "");
    let view = rig.view().settings;
    assert_eq!((view.pace_zones.len(), view.pace_error.as_str()), (8, ""));
}

#[test]
fn a_threshold_pace_suggests_zones_that_are_taken_only_when_confirmed() {
    let mut rig = Rig::new(SimConfig::full_control());
    pace(&mut rig, PaceAction::Add, 0, 0, "");
    let own = rig.view().settings.pace_zones[8].clone();
    pace(&mut rig, PaceAction::ThresholdPaceTyped, 0, 0, "4:25");
    let view = rig.view().settings;
    assert_eq!(view.threshold_pace, "4:25");
    // The suggestion sits beside the values in force; nothing is changed yet.
    assert_eq!(view.pace_zones[5].range, "5:30–5:45 /km");
    assert_eq!(view.pace_zones[5].suggested, "3:50–4:10");
    assert!(view.pace_zones[5].changes);
    assert_eq!(view.pace_zones[6].suggested, "3:30–3:50");
    assert_eq!(view.pace_zones[4].suggested, "4:20–4:30");
    assert_eq!(
        view.pace_zones[8].suggested, "",
        "an own zone gets no suggestion"
    );
    pace(&mut rig, PaceAction::ApplySuggestion, 0, 0, "");
    let view = rig.view().settings;
    assert_eq!(view.pace_zones[5].range, "3:50–4:10 /km");
    assert!(!view.pace_zones[5].changes, "taken");
    assert_eq!(view.pace_zones[8], own, "the own zone is left alone");
    // Still the user's to change afterwards.
    pace(&mut rig, PaceAction::SlowStep, INTERVAL, 1, "");
    assert_eq!(rig.view().settings.pace_zones[5].range, "3:50–4:15 /km");
    // Emptied again: no threshold, no suggestion, the zones stay.
    pace(&mut rig, PaceAction::ThresholdPaceTyped, 0, 0, " ");
    let view = rig.view().settings;
    assert_eq!(view.threshold_pace, "");
    assert_eq!(view.pace_zones[5].suggested, "");
    assert_eq!(view.pace_zones[5].range, "3:50–4:15 /km");
}

#[test]
fn a_threshold_pace_outside_the_range_is_refused_with_a_sentence() {
    let mut rig = Rig::new(SimConfig::full_control());
    // No pace at all is refused by the reader of the field.
    pace(&mut rig, PaceAction::ThresholdPaceTyped, 0, 0, "0:00");
    assert_eq!(rig.view().settings.threshold_pace, "");
    assert_eq!(
        rig.view().settings.pace_error,
        "Pace: 0:00 has no belt speed."
    );
    for typed in ["2:29", "15:01"] {
        pace(&mut rig, PaceAction::ThresholdPaceTyped, 0, 0, typed);
        let view = rig.view().settings;
        assert_eq!(view.threshold_pace, "", "{typed}");
        assert_eq!(
            view.pace_error,
            "A threshold pace lies between 2:30 and 15:00 per kilometre. Nothing was changed.",
            "{typed}"
        );
    }
    // Exactly the ends are taken, and their suggestions are ranges the right way round.
    for typed in ["2:30", "15:00"] {
        pace(&mut rig, PaceAction::ThresholdPaceTyped, 0, 0, typed);
        let view = rig.view().settings;
        assert_eq!(view.threshold_pace, typed);
        assert_eq!(view.pace_error, "");
        pace(&mut rig, PaceAction::ApplySuggestion, 0, 0, "");
        for (_, zone) in rig.app.settings().pace_zones.iter() {
            assert!(zone.range.slow().secs_per_km() >= zone.range.fast().secs_per_km());
            assert!(zone.range.mid_speed().centi_kmh() > 0);
        }
    }
    // The stepper stops at the ends.
    pace(&mut rig, PaceAction::ThresholdPaceStep, 0, 1000, "");
    assert_eq!(rig.view().settings.threshold_pace, "15:00");
    pace(&mut rig, PaceAction::ThresholdPaceStep, 0, -100_000, "");
    assert_eq!(rig.view().settings.threshold_pace, "2:30");
}

#[test]
fn a_refused_threshold_pace_names_the_range_in_the_unit_typed() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetUnits(Units::Imperial));
    pace(&mut rig, PaceAction::ThresholdPaceTyped, 0, 0, "3:00");
    assert_eq!(
        rig.view().settings.pace_error,
        "A threshold pace lies between 4:01 and 24:08 per mile. Nothing was changed."
    );
    // The ends named are taken.
    for typed in ["4:01", "24:08"] {
        pace(&mut rig, PaceAction::ThresholdPaceTyped, 0, 0, typed);
        assert_eq!(rig.view().settings.pace_error, "", "{typed}");
    }
}

#[test]
fn a_threshold_heart_rate_is_taken_with_its_unit_and_junk_changes_nothing() {
    let mut rig = Rig::new(SimConfig::full_control());
    pace(&mut rig, PaceAction::ThresholdHrTyped, 0, 0, "165 bpm");
    assert_eq!(rig.view().settings.threshold_hr, 165);
    pace(&mut rig, PaceAction::ThresholdHrTyped, 0, 0, "fast");
    assert_eq!(rig.view().settings.threshold_hr, 165);
    pace(&mut rig, PaceAction::ThresholdHrTyped, 0, 0, " ");
    assert_eq!(rig.view().settings.threshold_hr, 0, "emptied: cleared");
}

#[test]
fn a_threshold_heart_rate_suggests_heart_rate_zones_taken_only_when_confirmed() {
    let mut rig = Rig::new(SimConfig::full_control());
    pace(&mut rig, PaceAction::ThresholdHrTyped, 0, 0, "176");
    let view = rig.view().settings;
    assert_eq!(view.threshold_hr, 176);
    assert_eq!(view.hr_suggestion.len(), 5);
    assert_eq!(view.hr_suggestion[3].name, "Z4 Threshold");
    assert_eq!(view.hr_suggestion[3].current, "152–170 bpm");
    assert_eq!(view.hr_suggestion[3].suggested, "167–186 bpm");
    assert_eq!(view.hr_suggestion[4].suggested, "187–190 bpm");
    assert_eq!(view.hr_zones[3].low, 152, "not taken yet");
    pace(&mut rig, PaceAction::ApplyHrSuggestion, 0, 0, "");
    let view = rig.view().settings;
    let lows: Vec<i32> = view.hr_zones.iter().map(|z| z.low).collect();
    assert_eq!(lows, [114, 143, 158, 167, 187]);
    assert_eq!(
        stored_settings(&rig).expect("stored").hr_zones.lows(),
        [114, 143, 158, 167, 187]
    );
    // A threshold whose zone 5 would begin above the maximum (190): no suggestion, a reason.
    pace(&mut rig, PaceAction::ThresholdHrTyped, 0, 0, "200");
    let view = rig.view().settings;
    assert!(view.hr_suggestion.is_empty());
    assert_eq!(
        view.hr_suggestion_note,
        "Zone 5 would begin above your maximum heart rate. Raise the maximum first."
    );
    pace(&mut rig, PaceAction::ApplyHrSuggestion, 0, 0, "");
    let lows: Vec<i32> = rig.view().settings.hr_zones.iter().map(|z| z.low).collect();
    assert_eq!(lows, [114, 143, 158, 167, 187], "nothing taken");
    // Typed values are put into 80 to 220 bpm; cleared by emptying or the clear action.
    pace(&mut rig, PaceAction::ThresholdHrTyped, 0, 0, "500");
    assert_eq!(rig.view().settings.threshold_hr, 220);
    pace(&mut rig, PaceAction::ThresholdHrTyped, 0, 0, "1");
    assert_eq!(rig.view().settings.threshold_hr, 80);
    pace(&mut rig, PaceAction::ThresholdHrClear, 0, 0, "");
    assert_eq!(rig.view().settings.threshold_hr, 0);
}

#[test]
fn the_owners_threshold_puts_the_interval_templates_in_his_range() {
    let mut zones = PaceZones::default();
    zones
        .set_threshold_pace(Some(Pace::from_secs_per_km(265)))
        .expect("4:25 is in range");
    assert!(zones.apply_suggestion());
    let mut rig = Rig::with(
        Settings {
            pace_zones: Box::new(zones),
            // His belt goes faster than the default limit of 12.0 km/h.
            cap_speed: 2000,
            ..super::rig_settings()
        },
        None,
        SimConfig::full_control(),
    );
    rig.ui(UiIntent::ShowTemplates(true));
    let pace_of = |speed: u16| 360_000 / u32::from(speed);
    // One-minute and longer efforts: 3:50 to 4:10 per km.
    for key in [
        "minute-on-off",
        "five-by-one-km",
        "four-hundreds",
        "eight-hundreds",
        "pyramid",
    ] {
        let speeds = template_speeds(&rig, key, ZoneKey::Interval);
        assert!(!speeds.is_empty(), "{key}");
        for speed in speeds {
            assert!((230..=250).contains(&pace_of(speed)), "{key}: {speed}");
        }
    }
    // 30 s efforts are faster: 3:30 to 3:50 per km.
    let speeds = template_speeds(&rig, "thirty-fifteen", ZoneKey::Repetition);
    assert_eq!(speeds.len(), 2);
    for speed in speeds {
        assert!((210..=230).contains(&pace_of(speed)), "{speed}");
    }
    // Easy running is well slower than the threshold.
    let easy = template_speeds(&rig, "easy-run", ZoneKey::Easy);
    assert!(easy.iter().all(|&s| pace_of(s) >= 315), "{easy:?}");
}

#[test]
fn every_template_starts_on_a_fresh_install_and_asks_nothing_above_the_default_limits() {
    let count = Rig::new(SimConfig::full_control())
        .app
        .catalogue()
        .entries()
        .count();
    assert_eq!(count, 0, "templates are hidden until asked for");
    for index in 0..22 {
        let mut rig = rig_with(super::rig_settings());
        rig.ui(UiIntent::ShowTemplates(true));
        rig.ui(UiIntent::SelectWorkout(index));
        let view = rig.view().workouts;
        let name = view.selected_name.clone();
        assert!(view.selected_builtin, "{name}");
        assert!(view.can_start, "{name}");
        assert!(view.selected_within_limits, "{name}");
        assert_eq!(view.cap_message, "", "{name}");
        let summary = &view.workouts[usize::try_from(index).expect("index")];
        assert!(!summary.over_cap, "{name}");
        assert!(
            summary.peak_speed > 0 && summary.peak_speed <= 1200,
            "{name}"
        );
        assert!(summary.peak_incline <= 100, "{name}");
        assert!(
            !summary.group.is_empty() && !summary.description.is_empty(),
            "{name}"
        );
        rig.ui(UiIntent::StartSelected);
        let sheet = rig.view().notices.start_confirm;
        assert!(sheet.visible && !sheet.over_cap, "{name}");
        assert_eq!(sheet.held_note, "", "{name}");
        rig.ui(UiIntent::ConfirmStart);
        rig.advance(secs(5));
        let run = rig.view().run;
        assert_eq!(run.mode, RunMode::Workout, "{name}");
        assert!(
            run.steps.iter().all(|s| !s.speed_held && !s.incline_held),
            "{name}"
        );
    }
}

#[test]
fn a_changed_zone_changes_the_next_run_and_never_the_one_under_way() {
    let mut rig = rig_with(super::rig_settings());
    rig.ui(UiIntent::PasteApply(
        "1:00@easy + 3:00@tempo + 1:00@easy".to_owned(),
    ));
    rig.ui(UiIntent::SaveWorkout);
    assert_eq!(
        rig.view().workouts.selected_peak_speed,
        929,
        "the middle of the zone, not rounded"
    );
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(90));
    assert_eq!(rig.view().run.workout.step_index, 1);
    // 9.29 is sent; the simulator rounds down to its own 0.1 steps.
    assert_eq!(rig.sim_target(), 920);
    // Tempo becomes 5:00–6:00 while the run is in its tempo step.
    let before = rig.write_count();
    pace(&mut rig, PaceAction::FastStep, TEMPO, -12, "");
    pace(&mut rig, PaceAction::SlowStep, TEMPO, -12, "");
    assert_eq!(rig.view().settings.pace_zones[3].range, "5:00–6:00 /km");
    // The library shows the new speed at once ...
    assert_eq!(rig.view().workouts.selected_peak_speed, 1100);
    // ... and the run goes on as it was started: no new target, the same step list.
    rig.advance(secs(60));
    assert_eq!(speed_writes(rig.writes_since(before)), Vec::<u16>::new());
    assert_eq!(rig.sim_target(), 920);
    assert_eq!(rig.view().run.steps[1].speed, 929);
    rig.advance(secs(200));
    assert_eq!(rig.view().run.mode, RunMode::None, "finished");
    // The next run of the same workout uses the zone as it is now.
    rig.ui(UiIntent::FinishRun);
    rig.start_belt();
    rig.ui(UiIntent::StartSelected);
    assert_eq!(rig.view().notices.start_confirm.peak_speed, 1100);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(110));
    assert_eq!(rig.view().run.steps[1].speed, 1100);
    assert_eq!(rig.sim_target(), 1100);
}

#[test]
fn a_zone_above_the_limit_is_held_like_any_other_step() {
    // Tempo at 2:50–3:00 per km is about 20.6 km/h; the limit is 12.0.
    let mut rig = rig_with(super::rig_settings());
    pace(&mut rig, PaceAction::FastTyped, TEMPO, 0, "2:50");
    pace(&mut rig, PaceAction::SlowTyped, TEMPO, 0, "3:00");
    rig.ui(UiIntent::PasteApply("1:00@easy + 1:00@tempo".to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    let sheet = rig.view().notices.start_confirm;
    assert!(sheet.visible && sheet.over_cap);
    assert_eq!(
        sheet.held_note,
        "Your limit is 12.0 km/h; faster steps are held there. Change it in Settings, Treadmill."
    );
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(110));
    assert!(rig.view().run.steps[1].speed_held);
    assert_eq!(rig.sim_target(), 1200);
    assert!(
        speed_writes(rig.writes_since(before))
            .iter()
            .all(|&v| v <= 1200)
    );
}

#[test]
fn a_step_takes_a_zone_in_the_editor_and_keeps_its_speed_when_the_zone_is_deleted() {
    let mut rig = rig_with(super::rig_settings());
    pace(&mut rig, PaceAction::Add, 0, 0, "");
    pace(&mut rig, PaceAction::Rename, 8, 0, "Marathon");
    pace(&mut rig, PaceAction::FastTyped, 8, 0, "6:00");
    pace(&mut rig, PaceAction::SlowTyped, 8, 0, "6:00");
    rig.ui(UiIntent::PasteApply("5:00@8kmh".to_owned()));
    rig.ui(UiIntent::SetTargetMode {
        block: 0,
        step: -1,
        mode: TargetMode::Zone,
    });
    let row = rig.view().workouts.editor_rows[0].clone();
    assert_eq!(row.target, TargetMode::Zone);
    assert_eq!((row.target_text.as_str(), row.zone_index), ("Easy", 1));
    assert_eq!(row.belt_speed, 708, "the middle of the zone");
    // A place the list does not have changes nothing.
    for text in ["99", "-1", "x", ""] {
        rig.ui(UiIntent::SetField {
            block: 0,
            step: -1,
            field: EditorField::Zone,
            text: text.to_owned(),
        });
        assert_eq!(rig.view().workouts.editor_rows[0].zone_index, 1, "{text:?}");
    }
    rig.ui(UiIntent::SetField {
        block: 0,
        step: -1,
        field: EditorField::Zone,
        text: "8".to_owned(),
    });
    let row = rig.view().workouts.editor_rows[0].clone();
    assert_eq!((row.target_text.as_str(), row.zone_index), ("Marathon", 8));
    assert!(!row.zone_removed);
    assert_eq!(row.belt_speed, 1000);
    rig.ui(UiIntent::SaveWorkout);
    // The zone moves, the saved workout follows.
    pace(&mut rig, PaceAction::FastTyped, 8, 0, "5:00");
    pace(&mut rig, PaceAction::SlowTyped, 8, 0, "5:00");
    assert_eq!(rig.view().workouts.editor_rows[0].belt_speed, 1200);
    // Deleted: the step keeps 12.0 km/h, says so, and that speed is what is stored.
    pace(&mut rig, PaceAction::Delete, 8, 0, "");
    let row = rig.view().workouts.editor_rows[0].clone();
    assert_eq!(row.target, TargetMode::Zone);
    assert!(row.zone_removed);
    assert_eq!(
        (row.target_text.as_str(), row.zone_index),
        ("Zone removed", -1)
    );
    assert_eq!(row.belt_speed, 1200);
    let stored = stored_workouts(&rig).expect("stored after the delete");
    assert!(matches!(
        steps(&stored[0])[0].target,
        Target::Zone { zone: ZoneRef::Custom(_), speed } if speed.centi_kmh() == 1200
    ));
    // A new zone never takes the deleted one's place.
    pace(&mut rig, PaceAction::Add, 0, 0, "");
    assert!(rig.view().workouts.editor_rows[0].zone_removed);
    // It still starts and runs at the kept speed.
    rig.ui(UiIntent::StartSelected);
    assert!(rig.view().notices.start_confirm.visible);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(60));
    assert_eq!(rig.view().run.mode, RunMode::Workout);
    assert_eq!(rig.sim_target(), 1200);
    // Turned into a speed step it is an ordinary 12.0 km/h step.
    let mut rig2 = rig_with(super::rig_settings());
    rig2.ui(UiIntent::PasteApply("5:00@tempo".to_owned()));
    rig2.ui(UiIntent::SetTargetMode {
        block: 0,
        step: -1,
        mode: TargetMode::Speed,
    });
    let row = rig2.view().workouts.editor_rows[0].clone();
    assert_eq!(row.target, TargetMode::Speed);
    assert_eq!(row.target_text, "9.3");
}

#[test]
fn switched_off_the_tab_is_gone_and_everything_runs_at_the_default_table() {
    let mut zones = PaceZones::default();
    zones.set_fast(3, 300);
    zones.set_slow(3, 300);
    let own = zones.add().expect("room");
    let own_ref = zones.get(own).expect("there").0;
    let user_zones = zones.clone();
    let mut rig = Rig::with(
        Settings {
            pace_zones: Box::new(zones),
            features_off: vec!["pace-zones".to_owned()],
            ..super::rig_settings()
        },
        None,
        SimConfig::full_control(),
    );
    rig.app = std::mem::replace(
        &mut rig.app,
        crate::model::App::new(super::rig_settings(), None),
    )
    .with_workouts(vec![Workout {
        id: fennecpace_core::workout::model::WorkoutId::from_u128(0x100),
        name: "Mine".to_owned(),
        blocks: vec![Block::Step(Step::new(
            fennecpace_core::workout::model::StepKind::Work,
            fennecpace_core::workout::model::StepEnd::Time(secs(60)),
            Target::Zone {
                zone: own_ref,
                speed: Speed::from_centi_kmh(880),
            },
        ))],
    }]);
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    let view = rig.view();
    assert!(!view.settings.pace_zones_on);
    // Templates and zone steps use the default table, not the user's 5:00 tempo.
    assert_eq!(
        template_speeds(&rig, "tempo-run", ZoneKey::Tempo),
        [mid(ZoneKey::Tempo)]
    );
    assert_eq!(view.workouts.zone_names.len(), 8, "the built-in zones only");
    // A step in a zone of the user's own keeps its last speed and is marked.
    let row = &view.workouts.editor_rows[0];
    assert!(row.zone_removed);
    assert_eq!(row.belt_speed, 880);
    // The tab's intents do nothing while it is hidden, and the user's zones stay stored.
    pace(&mut rig, PaceAction::Reset, TEMPO, 0, "");
    pace(&mut rig, PaceAction::ThresholdPaceTyped, 0, 0, "4:25");
    assert_eq!(*rig.app.settings().pace_zones, user_zones);
    assert!(stored_settings(&rig).is_none());
    // Switched on again, the user's zones are back in force.
    rig.ui(UiIntent::SetFeature("pace-zones".to_owned(), true));
    assert!(rig.view().settings.pace_zones_on);
    assert_eq!(template_speeds(&rig, "tempo-run", ZoneKey::Tempo), [1200]);
    let row = &rig.view().workouts.editor_rows[0];
    assert!(!row.zone_removed);
    assert_eq!(row.target_text, "My zone 1");
}
