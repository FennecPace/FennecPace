//! Keeping the screen on: the wanted state across a run (feature `keep-screen-on`).

use fennecpace_sim::SimConfig;

use super::{Rig, running_free, secs};
use crate::model::settings::Settings;
use crate::model::view::{RunMode, RunPhase};
use crate::model::{SettingKey, SimOp, UiIntent};

#[test]
fn off_without_a_run() {
    let mut rig = Rig::new(SimConfig::full_control());
    assert!(!rig.view().screen_on, "idle, nothing connected");
    rig.connect();
    assert!(!rig.view().screen_on, "connected, no run");
}

#[test]
fn on_from_the_start_of_a_run_to_its_end() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    let view = rig.view();
    assert_eq!(view.run.phase, RunPhase::WaitingForBelt);
    assert!(view.screen_on, "waiting for the belt");
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(800));
    rig.advance(secs(10));
    let view = rig.view();
    assert_eq!(view.run.phase, RunPhase::Running);
    assert!(view.screen_on, "running");
    rig.ui(UiIntent::Pause);
    rig.advance(secs(1));
    let view = rig.view();
    assert_eq!(view.run.phase, RunPhase::Paused);
    assert!(view.screen_on, "paused");
    rig.ui(UiIntent::Resume);
    rig.advance(secs(2));
    rig.ui(UiIntent::Stop);
    assert!(rig.view().screen_on, "stopping: the run screen stays");
    rig.advance(secs(30));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    // The belt stands and the run is saved; its summary is read on the treadmill still.
    assert!(view.run.finished.visible);
    assert!(view.screen_on, "on the summary");
    rig.ui(UiIntent::FinishRun);
    let view = rig.view();
    assert!(!view.run.finished.visible);
    assert!(!view.screen_on, "after Finish");
}

#[test]
fn off_when_the_summary_is_left_with_discard() {
    let mut rig = running_free();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert!(view.screen_on, "on the summary");
    rig.ui(UiIntent::DiscardRun);
    assert!(!rig.view().screen_on, "after Discard");
}

#[test]
fn off_on_the_summary_when_the_setting_is_switched_off() {
    let mut rig = Rig::with(
        Settings {
            keep_screen_on: false,
            ..Settings::default()
        },
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(800));
    rig.advance(secs(10));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert!(!view.screen_on);
}

#[test]
fn on_while_the_link_is_lost_mid_run() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    let view = rig.view();
    assert!(view.notices.link_lost.visible);
    assert!(view.screen_on);
}

#[test]
fn on_while_a_workout_waits_for_its_start_confirmation() {
    let mut rig = Rig::connected();
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::Workout);
    assert!(view.notices.start_confirm.visible);
    assert!(view.screen_on);
}

#[test]
fn off_when_the_setting_is_off_also_mid_run() {
    let mut rig = running_free();
    assert!(rig.view().screen_on);
    rig.ui(UiIntent::SetOption(SettingKey::KeepScreenOn, false));
    assert!(
        !rig.view().screen_on,
        "switched off mid-run: released at once"
    );
    rig.ui(UiIntent::SetOption(SettingKey::KeepScreenOn, true));
    assert!(rig.view().screen_on);

    let mut rig = Rig::with(
        Settings {
            keep_screen_on: false,
            ..Settings::default()
        },
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    assert!(!rig.view().screen_on);
}

#[test]
fn the_old_flag_key_no_longer_switches_it() {
    let mut rig = running_free();
    // The feature is stable; the setting is the one switch.
    rig.ui(UiIntent::SetFeature("keep-screen-on".to_owned(), false));
    let view = rig.view();
    assert!(view.settings.keep_screen_on);
    assert!(view.screen_on);
}

#[test]
fn a_platform_without_a_keeper_says_so_and_the_run_is_unchanged() {
    let rig = Rig::new(SimConfig::full_control());
    assert!(rig.view().settings.keep_screen_on_supported);
    let app = rig.app.with_screen_keeper(false);
    let view = app.view();
    assert!(!view.settings.keep_screen_on_supported);
}
