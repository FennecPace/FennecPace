//! Cues end to end: what the model hands the sound player, and what the run screen shows.

use std::time::Duration;

use fennecpace_core::cues::Cue;
use fennecpace_sim::SimConfig;

use super::{Rig, running_free, secs};
use crate::model::settings::Settings;
use crate::model::view::SpeedNote;
use crate::model::{Command, SettingKey, SimOp, UiIntent, Volume};

/// 8 km/h for 0:30, then 12 km/h (the default cap) for 0:30, then 10 km/h for 0:30.
const WORKOUT: &str = "0:30@8kmh + 0:30@12kmh + 0:30@10kmh";

fn workout_rig(settings: Settings, env: &str) -> Rig {
    let mut rig = Rig::with(settings, Some(env), SimConfig::full_control());
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::PasteApply(WORKOUT.to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig
}

/// The cues handed to the player since command `from`.
fn cues_since(rig: &Rig, from: usize) -> Vec<(Cue, Volume)> {
    rig.commands
        .get(from..)
        .unwrap_or(&[])
        .iter()
        .filter_map(|c| match c {
            Command::PlayCue(cue, volume) => Some((*cue, *volume)),
            _ => None,
        })
        .collect()
}

fn only_cues(cues: &[(Cue, Volume)]) -> Vec<Cue> {
    cues.iter().map(|&(c, _)| c).collect()
}

/// Advances until the workout is in step `index` (0-based), at most a minute.
fn until_step(rig: &mut Rig, index: i32) {
    for _ in 0..600 {
        if rig.view().run.workout.step_index == index {
            return;
        }
        rig.advance(Duration::from_millis(100));
    }
    panic!("step {index} not reached");
}

#[test]
fn a_faster_step_gets_its_countdown_even_with_every_sound_switched_off() {
    let settings = Settings {
        sounds: false,
        countdown_beeps: false,
        lap_sound: false,
        volume: Volume::Quiet,
        ..Settings::default()
    };
    let mut rig = workout_rig(settings, "simulated-treadmill");
    rig.advance(secs(20));
    let from = rig.commands.len();
    until_step(&mut rig, 1);
    let cues = cues_since(&rig, from);
    assert_eq!(
        only_cues(&cues),
        [
            Cue::Countdown(3),
            Cue::Countdown(2),
            Cue::Countdown(1),
            Cue::StepStart
        ]
    );
    assert!(cues.iter().all(|&(_, v)| v == Volume::Quiet));
    // The slower third step stays silent with these settings.
    let from = rig.commands.len();
    until_step(&mut rig, 2);
    assert!(cues_since(&rig, from).is_empty());
}

#[test]
fn a_slower_step_follows_the_countdown_switch() {
    let mut rig = workout_rig(Settings::default(), "simulated-treadmill");
    until_step(&mut rig, 1);
    // The belt reaches 12 km/h in this step: that is the "at speed" cue.
    let from = rig.commands.len();
    until_step(&mut rig, 2);
    assert_eq!(
        only_cues(&cues_since(&rig, from)),
        [
            Cue::AtSpeed,
            Cue::Countdown(3),
            Cue::Countdown(2),
            Cue::Countdown(1),
            Cue::StepStart
        ]
    );
}

#[test]
fn the_countdown_shows_in_the_view_and_clears_at_the_step() {
    let mut rig = workout_rig(Settings::default(), "simulated-treadmill");
    assert_eq!(rig.view().run.countdown, 0);
    let mut seen = Vec::new();
    for _ in 0..400 {
        rig.advance(Duration::from_millis(100));
        let shown = rig.view().run.countdown;
        if seen.last() != Some(&shown) {
            seen.push(shown);
        }
        if rig.view().run.workout.step_index == 1 {
            break;
        }
    }
    assert_eq!(seen, [0, 3, 2, 1, 0]);
}

#[test]
fn pausing_during_the_countdown_clears_it_and_resume_sounds_it_again() {
    let mut rig = workout_rig(Settings::default(), "simulated-treadmill");
    while rig.view().run.countdown != 2 {
        rig.advance(Duration::from_millis(100));
    }
    rig.ui(UiIntent::Pause);
    rig.advance(secs(3));
    assert_eq!(rig.view().run.countdown, 0);
    let from = rig.commands.len();
    rig.ui(UiIntent::Resume);
    rig.advance(secs(5));
    let cues = only_cues(&cues_since(&rig, from));
    assert_eq!(cues.first(), Some(&Cue::Countdown(2)), "{cues:?}");
    assert!(cues.contains(&Cue::StepStart), "{cues:?}");
}

#[test]
fn speeding_up_ahead_of_the_step_with_the_ramp_lead() {
    let settings = Settings {
        sounds: false,
        ramp_lead: true,
        ..Settings::default()
    };
    let mut rig = workout_rig(settings, "simulated-treadmill");
    rig.advance(secs(15));
    let from = rig.commands.len();
    let mut note_seen = false;
    for _ in 0..200 {
        rig.advance(Duration::from_millis(100));
        note_seen |= rig.view().run.speed_note == SpeedNote::SpeedingUp;
        if rig.view().run.workout.step_index == 1 {
            break;
        }
    }
    let cues = only_cues(&cues_since(&rig, from));
    assert_eq!(cues.first(), Some(&Cue::SpeedingUp), "{cues:?}");
    assert!(note_seen);
}

#[test]
fn a_quick_jump_of_2_kmh_in_a_free_run_ends_with_at_speed() {
    let mut rig = running_free();
    let from = rig.commands.len();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(1));
    assert!(cues_since(&rig, from).is_empty(), "not there yet");
    rig.advance(secs(10));
    assert_eq!(
        cues_since(&rig, from),
        [(Cue::AtSpeed, Volume::Normal)],
        "once"
    );
}

#[test]
fn a_small_step_in_a_free_run_has_no_at_speed() {
    let mut rig = running_free();
    let from = rig.commands.len();
    rig.ui(UiIntent::RequestSpeed(1050));
    rig.advance(secs(10));
    assert!(cues_since(&rig, from).is_empty());
}

#[test]
fn a_manual_lap_beeps_unless_lap_sound_is_off() {
    let mut rig = running_free();
    let from = rig.commands.len();
    rig.ui(UiIntent::Lap);
    assert_eq!(only_cues(&cues_since(&rig, from)), [Cue::Lap]);

    rig.ui(UiIntent::SetOption(SettingKey::LapSound, false));
    let from = rig.commands.len();
    rig.ui(UiIntent::Lap);
    assert!(cues_since(&rig, from).is_empty());
}

#[test]
fn a_dropped_link_warns_even_with_sounds_off() {
    let mut rig = running_free();
    rig.ui(UiIntent::SetOption(SettingKey::Sounds, false));
    let from = rig.commands.len();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(2));
    assert_eq!(only_cues(&cues_since(&rig, from)), [Cue::Warning]);
}

#[test]
fn a_console_change_in_a_workout_warns_once() {
    let mut rig = workout_rig(Settings::default(), "simulated-treadmill");
    rig.advance(secs(5));
    let from = rig.commands.len();
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-200)));
    rig.advance(secs(2));
    assert!(rig.view().notices.console_override.visible);
    rig.advance(secs(3));
    let cues = only_cues(&cues_since(&rig, from));
    assert_eq!(
        cues.iter().filter(|&&c| c == Cue::Warning).count(),
        1,
        "{cues:?}"
    );
}

#[test]
fn a_console_change_in_a_free_run_is_a_toast_and_no_warning() {
    let mut rig = running_free();
    let from = rig.commands.len();
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-200)));
    rig.advance(secs(5));
    assert!(!only_cues(&cues_since(&rig, from)).contains(&Cue::Warning));
}

#[test]
fn no_cues_outside_a_run() {
    let mut rig = Rig::connected();
    let from = rig.commands.len();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    assert!(cues_since(&rig, from).is_empty());
}

#[test]
fn volume_and_sounds_are_settings_and_saved() {
    let mut rig = Rig::new(SimConfig::full_control());
    assert!(rig.view().settings.sounds);
    assert_eq!(rig.view().settings.volume, Volume::Normal);
    rig.ui(UiIntent::SetOption(SettingKey::Sounds, false));
    assert!(!rig.app.settings().sounds);
    assert!(!rig.view().settings.sounds);
    let from = rig.commands.len();
    rig.ui(UiIntent::SetVolume(Volume::Loud));
    assert_eq!(rig.app.settings().volume, Volume::Loud);
    assert_eq!(rig.view().settings.volume, Volume::Loud);
    let commands = rig.commands.get(from..).unwrap_or(&[]);
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, Command::SaveSettings(s) if s.volume == Volume::Loud))
    );
    // Choosing a level plays it, even with the optional sounds off.
    assert_eq!(cues_since(&rig, from), [(Cue::StepStart, Volume::Loud)]);
    let from = rig.commands.len();
    rig.ui(UiIntent::TestSound);
    assert_eq!(cues_since(&rig, from), [(Cue::StepStart, Volume::Loud)]);
}
