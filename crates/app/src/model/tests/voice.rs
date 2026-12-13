//! Voice cues end to end: what the model hands the speaker, next to the tones, and that the
//! voice never changes what the belt is sent.

use fennecpace_core::cues::Cue;
use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::settings::Settings;
use crate::model::voice::{VoiceCategory, VoiceMessages};
use crate::model::{App, Command, SettingKey, SimOp, UiIntent};

/// 8 km/h for 0:30, then 12 km/h for 0:30 (faster), then 10 km/h for 0:30 (slower). The
/// shorthand makes the first step the warm-up and the last the cool-down.
const WORKOUT: &str = "0:30@8kmh + 0:30@12kmh + 0:30@10kmh";

const ENV: &str = "simulated-treadmill,voice-cues";

fn voice_settings() -> Settings {
    Settings {
        voice_cues: true,
        ..Settings::default()
    }
}

/// A rig whose platform can (`available`) or cannot speak, not connected yet.
fn rig(settings: Settings, env: &str, available: bool) -> Rig {
    let mut rig = Rig::with(settings.clone(), Some(env), SimConfig::full_control());
    rig.app = App::new(super::agreed(settings), Some(env)).with_voice(available);
    rig
}

fn start_workout(rig: &mut Rig) {
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::PasteApply(WORKOUT.to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
}

/// The workout run to its end (with time to spare for the stop).
fn whole_workout(settings: Settings, env: &str, available: bool) -> Rig {
    let mut rig = rig(settings, env, available);
    start_workout(&mut rig);
    rig.advance(secs(100));
    rig
}

fn spoken(commands: &[Command]) -> Vec<String> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::Speak(text, _) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn tones(commands: &[Command]) -> Vec<Cue> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::PlayCue(cue, _) => Some(*cue),
            _ => None,
        })
        .collect()
}

/// Speech and tones in the order handed to the driver.
fn said_and_sounded(commands: &[Command]) -> Vec<String> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::Speak(text, _) => Some(format!("say {text}")),
            Command::PlayCue(cue, _) => Some(format!("tone {cue:?}")),
            _ => None,
        })
        .collect()
}

#[test]
fn a_workout_is_said_step_by_step() {
    let rig = whole_workout(voice_settings(), ENV, true);
    assert_eq!(
        spoken(&rig.commands),
        [
            "Warm up, 30 seconds at 8 kilometres per hour.",
            "Next: 30 seconds at 12 kilometres per hour.",
            "Work, 30 seconds at 12 kilometres per hour.",
            "Next: cool down, 30 seconds at 10 kilometres per hour.",
            "Cool down, 30 seconds at 10 kilometres per hour.",
            "Next: finish.",
            "Workout complete.",
        ]
    );
}

#[test]
fn the_end_is_said_once_and_the_summary_is_silent() {
    let mut rig = whole_workout(voice_settings(), ENV, true);
    assert!(rig.view().run.finished.visible, "the summary is up");
    let complete = spoken(&rig.commands)
        .iter()
        .filter(|text| *text == "Workout complete.")
        .count();
    assert_eq!(complete, 1);
    let from = rig.commands.len();
    rig.advance(secs(60));
    rig.ui(UiIntent::FinishRun);
    rig.advance(secs(5));
    let after = rig.commands.get(from..).unwrap_or(&[]);
    assert!(spoken(after).is_empty(), "{after:?}");
    assert!(tones(after).is_empty(), "{after:?}");
}

#[test]
fn a_stopped_workout_says_nothing_on_its_summary() {
    let mut rig = rig(voice_settings(), ENV, true);
    start_workout(&mut rig);
    rig.advance(secs(25));
    let from = rig.commands.len();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    assert!(rig.view().run.finished.visible, "the summary is up");
    rig.ui(UiIntent::DiscardRun);
    rig.advance(secs(5));
    let after = rig.commands.get(from..).unwrap_or(&[]);
    assert!(spoken(after).is_empty(), "{after:?}");
}

#[test]
fn imperial_units_are_said_in_miles() {
    let settings = Settings {
        units: crate::model::Units::Imperial,
        ..voice_settings()
    };
    let rig = whole_workout(settings, ENV, true);
    let said = spoken(&rig.commands);
    assert_eq!(
        said.first().map(String::as_str),
        Some("Warm up, 30 seconds at 5 miles per hour.")
    );
}

#[test]
fn the_voice_replaces_optional_tones_but_never_a_mandatory_one() {
    let rig = whole_workout(voice_settings(), ENV, true);
    let order = said_and_sounded(&rig.commands);
    // Into the faster step: the countdown and the step start are mandatory and keep their
    // tones; the voice comes right after the step start's tone.
    let faster = order
        .iter()
        .position(|s| s == "say Work, 30 seconds at 12 kilometres per hour.")
        .expect("said");
    assert_eq!(
        order.get(faster - 4..faster).map(<[String]>::to_vec),
        Some(
            [
                "tone Countdown(3)",
                "tone Countdown(2)",
                "tone Countdown(1)",
                "tone StepStart",
            ]
            .map(str::to_owned)
            .to_vec()
        )
    );
    // Into the slower step and at the end the tones are optional: the voice replaces the step
    // start and the end; the countdown is not said, so its tones stay.
    let slower = order
        .iter()
        .position(|s| s == "say Cool down, 30 seconds at 10 kilometres per hour.")
        .expect("said");
    assert_eq!(
        order.get(slower - 3..=slower).map(<[String]>::to_vec),
        Some(
            [
                "tone Countdown(3)",
                "tone Countdown(2)",
                "tone Countdown(1)",
                "say Cool down, 30 seconds at 10 kilometres per hour.",
            ]
            .map(str::to_owned)
            .to_vec()
        )
    );
    let t = tones(&rig.commands);
    assert!(!t.contains(&Cue::WorkoutDone), "{t:?}");
    assert_eq!(
        t.iter().filter(|&&c| c == Cue::StepStart).count(),
        2,
        "{t:?}"
    );
}

#[test]
fn without_voice_the_tones_are_as_before() {
    let rig = whole_workout(Settings::default(), ENV, true);
    let t = tones(&rig.commands);
    assert!(t.contains(&Cue::WorkoutDone), "{t:?}");
    assert_eq!(
        t.iter().filter(|&&c| c == Cue::StepStart).count(),
        3,
        "{t:?}"
    );
}

#[test]
fn nothing_is_said_with_the_setting_off() {
    let rig = whole_workout(Settings::default(), ENV, true);
    assert!(spoken(&rig.commands).is_empty());
}

#[test]
fn the_setting_alone_switches_the_voice_without_a_flag() {
    let rig = whole_workout(voice_settings(), "simulated-treadmill", true);
    assert!(!spoken(&rig.commands).is_empty());
}

#[test]
fn nothing_is_said_where_the_platform_cannot_speak() {
    let rig = whole_workout(voice_settings(), ENV, false);
    assert!(spoken(&rig.commands).is_empty());
    let t = tones(&rig.commands);
    assert!(t.contains(&Cue::WorkoutDone), "the tones stay: {t:?}");
}

#[test]
fn the_voice_never_changes_what_the_belt_is_sent() {
    let quiet = whole_workout(Settings::default(), ENV, true);
    let voiced = whole_workout(voice_settings(), ENV, true);
    assert!(!spoken(&voiced.commands).is_empty());
    assert_eq!(quiet.writes, voiced.writes);
}

#[test]
fn a_free_run_has_no_step_cues() {
    let mut rig = rig(voice_settings(), ENV, true);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.ui(UiIntent::Lap);
    rig.advance(secs(60));
    assert!(spoken(&rig.commands).is_empty());
}

#[test]
fn a_lost_link_is_said_beside_its_tone() {
    let mut rig = rig(voice_settings(), ENV, true);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(10));
    let from = rig.commands.len();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(2));
    let after = rig.commands.get(from..).unwrap_or(&[]);
    assert_eq!(
        said_and_sounded(after),
        ["tone Warning", "say Treadmill connection lost."]
    );
}

/// What is said and sounded after a console speed change 5 s into the workout.
fn after_console_change(settings: Settings) -> Vec<String> {
    let mut rig = rig(settings, ENV, true);
    start_workout(&mut rig);
    rig.advance(secs(5));
    let from = rig.commands.len();
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-200)));
    rig.advance(secs(5));
    said_and_sounded(rig.commands.get(from..).unwrap_or(&[]))
}

#[test]
fn a_console_change_in_a_workout_is_said_when_chosen() {
    let mut settings = voice_settings();
    settings
        .voice_messages
        .set(VoiceCategory::TreadmillChanges, true);
    assert_eq!(
        after_console_change(settings),
        ["tone Warning", "say Speed changed on the treadmill."]
    );
}

#[test]
fn a_console_change_is_not_said_by_default_and_its_tone_stays() {
    assert_eq!(after_console_change(voice_settings()), ["tone Warning"]);
}

#[test]
fn stop_silences_the_voice() {
    let mut rig = rig(voice_settings(), ENV, true);
    start_workout(&mut rig);
    rig.advance(secs(25));
    let from = rig.commands.len();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(10));
    let after = rig.commands.get(from..).unwrap_or(&[]);
    assert!(after.contains(&Command::StopSpeech), "{after:?}");
    assert!(spoken(after).is_empty(), "{after:?}");
}

#[test]
fn switching_voice_cues_off_silences_the_voice_once() {
    let mut rig = rig(voice_settings(), ENV, true);
    let from = rig.commands.len();
    rig.ui(UiIntent::SetOption(SettingKey::VoiceCues, false));
    rig.ui(UiIntent::ConfirmMute);
    rig.ui(UiIntent::SetOption(SettingKey::VoiceCues, false));
    let stops = rig.commands[from..]
        .iter()
        .filter(|c| **c == Command::StopSpeech)
        .count();
    assert_eq!(stops, 1);

    // The old flag key is no second switch any more.
    let mut flagless = self::rig(voice_settings(), "simulated-treadmill", true);
    let from = flagless.commands.len();
    flagless.ui(UiIntent::SetFeature("voice-cues".to_owned(), false));
    assert!(!flagless.commands[from..].contains(&Command::StopSpeech));
    assert!(flagless.view().settings.voice_cues);
}

#[test]
fn without_speech_settings_say_what_to_install() {
    let hint = "Install espeak-ng.";
    let mut missing = rig(voice_settings(), ENV, false);
    missing.app = App::new(super::agreed(voice_settings()), Some(ENV))
        .with_voice(false)
        .with_voice_hint(Some(hint.to_owned()));
    let view = missing.view().settings;
    assert!(!view.voice_available);
    assert_eq!(view.voice_unavailable, hint);
    // A hint never makes the platform speak, and is not shown where it can.
    let mut speaking = rig(voice_settings(), ENV, true);
    speaking.app = App::new(super::agreed(voice_settings()), Some(ENV))
        .with_voice(true)
        .with_voice_hint(Some(hint.to_owned()));
    assert_eq!(speaking.view().settings.voice_unavailable, "");
}

#[test]
fn the_settings_row_follows_the_platform() {
    let on = rig(voice_settings(), ENV, true).view().settings;
    assert!(on.voice_available && on.voice_cues);
    assert_eq!(on.voice_unavailable, "");
    let unavailable = rig(voice_settings(), ENV, false).view().settings;
    assert!(!unavailable.voice_available);
    assert_eq!(
        unavailable.voice_unavailable,
        "Not available on this device yet"
    );
}

#[test]
fn a_voiced_run_ends_as_a_quiet_one() {
    // Nothing comes back from the speaker: a speaker that fails (see `speech::tests`) cannot
    // change a run. The run screen of a voiced run equals a quiet one's.
    let quiet = whole_workout(Settings::default(), ENV, true);
    let voiced = whole_workout(voice_settings(), ENV, true);
    assert_eq!(quiet.view().run, voiced.view().run);
}

/// Settings with voice cues on and only `category` switched off.
fn without(category: VoiceCategory) -> Settings {
    let mut settings = voice_settings();
    settings.voice_messages = VoiceMessages::ALL_ON;
    settings.voice_messages.set(category, false);
    settings
}

const WHOLE_WORKOUT_SAID: [&str; 7] = [
    "Warm up, 30 seconds at 8 kilometres per hour.",
    "Next: 30 seconds at 12 kilometres per hour.",
    "Work, 30 seconds at 12 kilometres per hour.",
    "Next: cool down, 30 seconds at 10 kilometres per hour.",
    "Cool down, 30 seconds at 10 kilometres per hour.",
    "Next: finish.",
    "Workout complete.",
];

#[test]
fn step_start_off_silences_the_step_starts_only() {
    let rig = whole_workout(without(VoiceCategory::StepStart), ENV, true);
    assert_eq!(
        spoken(&rig.commands),
        [
            "Next: 30 seconds at 12 kilometres per hour.",
            "Next: cool down, 30 seconds at 10 kilometres per hour.",
            "Next: finish.",
            "Workout complete.",
        ]
    );
    // Nothing is said at a step start now, so its optional tone is back: all three sound.
    let t = tones(&rig.commands);
    assert_eq!(
        t.iter().filter(|&&c| c == Cue::StepStart).count(),
        3,
        "{t:?}"
    );
}

#[test]
fn next_step_off_silences_the_announcements_only() {
    let rig = whole_workout(without(VoiceCategory::NextStep), ENV, true);
    assert_eq!(
        spoken(&rig.commands),
        [
            "Warm up, 30 seconds at 8 kilometres per hour.",
            "Work, 30 seconds at 12 kilometres per hour.",
            "Cool down, 30 seconds at 10 kilometres per hour.",
            "Next: finish.",
            "Workout complete.",
        ]
    );
}

#[test]
fn end_of_workout_off_silences_the_end_only() {
    let rig = whole_workout(without(VoiceCategory::EndOfWorkout), ENV, true);
    assert_eq!(
        spoken(&rig.commands),
        WHOLE_WORKOUT_SAID.get(..5).expect("five")
    );
    // The end's tone comes back.
    assert!(tones(&rig.commands).contains(&Cue::WorkoutDone));
}

#[test]
fn the_warning_categories_leave_the_workout_alone() {
    for category in [
        VoiceCategory::ConnectionLost,
        VoiceCategory::TreadmillChanges,
    ] {
        let rig = whole_workout(without(category), ENV, true);
        assert_eq!(spoken(&rig.commands), WHOLE_WORKOUT_SAID, "{category:?}");
    }
}

/// What is said and sounded when the link drops in a free run.
fn after_link_drop(settings: Settings) -> Vec<String> {
    let mut rig = rig(settings, ENV, true);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(10));
    let from = rig.commands.len();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(2));
    said_and_sounded(rig.commands.get(from..).unwrap_or(&[]))
}

#[test]
fn connection_lost_off_keeps_the_warning_tone_and_the_notice() {
    assert_eq!(
        after_link_drop(without(VoiceCategory::ConnectionLost)),
        ["tone Warning"]
    );
    // The on-screen notice does not depend on the voice.
    let quiet = link_dropped(without(VoiceCategory::ConnectionLost));
    let said = link_dropped(voice_settings());
    assert!(quiet.view().notices.link_lost.visible);
    assert_eq!(quiet.view().notices, said.view().notices);
}

/// A free run whose link dropped 2 s ago.
fn link_dropped(settings: Settings) -> Rig {
    let mut rig = rig(settings, ENV, true);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.advance(secs(5));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(2));
    rig
}

#[test]
fn other_categories_off_keep_the_lost_link_said() {
    for category in VoiceCategory::ALL
        .into_iter()
        .filter(|&c| c != VoiceCategory::ConnectionLost)
    {
        assert_eq!(
            after_link_drop(without(category)),
            ["tone Warning", "say Treadmill connection lost."],
            "{category:?}"
        );
    }
}

#[test]
fn the_master_switch_wins_over_every_category() {
    let settings = Settings {
        voice_cues: false,
        voice_messages: VoiceMessages::ALL_ON,
        ..Settings::default()
    };
    let rig = whole_workout(settings.clone(), ENV, true);
    assert!(spoken(&rig.commands).is_empty());
    assert_eq!(after_link_drop(settings), ["tone Warning"]);
}

#[test]
fn the_categories_never_change_what_the_belt_is_sent() {
    let all = whole_workout(voice_settings(), ENV, true);
    for category in VoiceCategory::ALL {
        let less = whole_workout(without(category), ENV, true);
        assert_eq!(all.writes, less.writes, "{category:?}");
    }
}

#[test]
fn the_settings_list_the_categories_connection_first() {
    let view = rig(voice_settings(), ENV, true).view().settings;
    let titles: Vec<&str> = view
        .voice_messages
        .iter()
        .map(|m| m.title.as_str())
        .collect();
    assert_eq!(
        titles,
        [
            "Connection lost",
            "Next step",
            "Step start",
            "End of workout",
            "Changes on the treadmill"
        ]
    );
    let on: Vec<bool> = view.voice_messages.iter().map(|m| m.on).collect();
    assert_eq!(on, [true, true, true, true, false]);
    assert!(
        view.voice_messages
            .iter()
            .all(|m| !m.description.is_empty())
    );
}

#[test]
fn a_category_switch_is_stored_and_shown() {
    let mut rig = rig(voice_settings(), ENV, true);
    rig.ui(UiIntent::SetVoiceMessage(4, true));
    rig.ui(UiIntent::SetVoiceMessage(0, false));
    rig.ui(UiIntent::ConfirmMute);
    assert!(rig.app.settings().voice_messages.treadmill_changes);
    assert!(!rig.app.settings().voice_messages.connection_lost);
    let on: Vec<bool> = rig
        .view()
        .settings
        .voice_messages
        .iter()
        .map(|m| m.on)
        .collect();
    assert_eq!(on, [false, true, true, true, true]);
}

#[test]
fn a_category_index_outside_the_list_changes_nothing() {
    let mut rig = rig(voice_settings(), ENV, true);
    let before = rig.app.settings().clone();
    rig.ui(UiIntent::SetVoiceMessage(5, false));
    rig.ui(UiIntent::SetVoiceMessage(-1, false));
    assert_eq!(rig.app.settings(), &before);
}

#[test]
fn the_category_rows_stay_listed_with_the_master_switch_off() {
    let view = rig(Settings::default(), ENV, true).view().settings;
    assert!(!view.voice_cues);
    assert_eq!(view.voice_messages.len(), VoiceCategory::ALL.len());
}
