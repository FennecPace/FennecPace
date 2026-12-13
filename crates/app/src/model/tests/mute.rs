//! Switching off a safety cue asks first: the spoken "connection lost", and the master switch
//! "Voice cues" while that category is on. Confirm switches it off, Keep on leaves it on,
//! switching back on and every other cue switch need no confirmation.

use fennecpace_sim::SimConfig;

use super::Rig;
use crate::model::settings::Settings;
use crate::model::types::SettingKey;
use crate::model::view::MuteConfirm;
use crate::model::voice::{SafetyMute, VoiceCategory};
use crate::model::{App, UiIntent};

const ENV: &str = "simulated-treadmill,voice-cues";
const CONNECTION_LOST: i32 = 0;

/// Voice cues on, every category at its default ("Connection lost" on), the platform speaks.
fn rig() -> Rig {
    let settings = Settings {
        voice_cues: true,
        ..Settings::default()
    };
    let mut rig = Rig::with(settings.clone(), Some(ENV), SimConfig::full_control());
    rig.app = App::new(super::agreed(settings), Some(ENV)).with_voice(true);
    rig
}

fn sheet(rig: &Rig) -> MuteConfirm {
    rig.view().settings.mute_confirm
}

fn connection_lost_on(rig: &Rig) -> bool {
    rig.app.settings().voice_messages.connection_lost
}

#[test]
fn switching_off_connection_lost_asks_first_and_changes_nothing_yet() {
    let mut rig = rig();
    let before = rig.app.settings().clone();
    rig.ui(UiIntent::SetVoiceMessage(CONNECTION_LOST, false));
    let sheet = sheet(&rig);
    assert!(sheet.visible);
    assert_eq!(sheet.title, SafetyMute::ConnectionLost.title());
    assert!(sheet.text.contains("Treadmill connection lost."));
    assert!(sheet.text.contains("belt may still be moving"));
    assert_eq!(
        rig.app.settings(),
        &before,
        "nothing is stored before the answer"
    );
    assert!(
        rig.view().settings.voice_messages[0].on,
        "the switch stays on"
    );
}

#[test]
fn confirm_switches_connection_lost_off() {
    let mut rig = rig();
    rig.ui(UiIntent::SetVoiceMessage(CONNECTION_LOST, false));
    rig.ui(UiIntent::ConfirmMute);
    assert!(!connection_lost_on(&rig));
    assert!(!rig.view().settings.voice_messages[0].on);
    assert!(!sheet(&rig).visible);
}

#[test]
fn keep_on_leaves_connection_lost_on() {
    let mut rig = rig();
    let before = rig.app.settings().clone();
    rig.ui(UiIntent::SetVoiceMessage(CONNECTION_LOST, false));
    rig.ui(UiIntent::KeepCue);
    assert!(connection_lost_on(&rig));
    assert_eq!(rig.app.settings(), &before);
    assert!(!sheet(&rig).visible);
}

#[test]
fn switching_connection_lost_back_on_needs_no_confirmation() {
    let mut rig = rig();
    rig.ui(UiIntent::SetVoiceMessage(CONNECTION_LOST, false));
    rig.ui(UiIntent::ConfirmMute);
    rig.ui(UiIntent::SetVoiceMessage(CONNECTION_LOST, true));
    assert!(connection_lost_on(&rig));
    assert!(!sheet(&rig).visible);
}

#[test]
fn switching_off_voice_cues_asks_first() {
    let mut rig = rig();
    rig.ui(UiIntent::SetOption(SettingKey::VoiceCues, false));
    let sheet = sheet(&rig);
    assert!(sheet.visible);
    assert_eq!(sheet.title, SafetyMute::VoiceCues.title());
    assert!(sheet.text.contains("Treadmill connection lost."));
    assert!(rig.app.settings().voice_cues, "still on until confirmed");
}

#[test]
fn confirm_switches_voice_cues_off() {
    let mut rig = rig();
    rig.ui(UiIntent::SetOption(SettingKey::VoiceCues, false));
    rig.ui(UiIntent::ConfirmMute);
    assert!(!rig.app.settings().voice_cues);
    assert!(connection_lost_on(&rig), "the category keeps its choice");
    assert!(!sheet(&rig).visible);
}

#[test]
fn keep_on_leaves_voice_cues_on() {
    let mut rig = rig();
    rig.ui(UiIntent::SetOption(SettingKey::VoiceCues, false));
    rig.ui(UiIntent::KeepCue);
    assert!(rig.app.settings().voice_cues);
    assert!(!sheet(&rig).visible);
}

#[test]
fn switching_voice_cues_back_on_needs_no_confirmation() {
    let mut rig = rig();
    rig.ui(UiIntent::SetOption(SettingKey::VoiceCues, false));
    rig.ui(UiIntent::ConfirmMute);
    rig.ui(UiIntent::SetOption(SettingKey::VoiceCues, true));
    assert!(rig.app.settings().voice_cues);
    assert!(!sheet(&rig).visible);
}

#[test]
fn voice_cues_off_without_connection_lost_needs_no_confirmation() {
    let mut rig = rig();
    rig.ui(UiIntent::SetVoiceMessage(CONNECTION_LOST, false));
    rig.ui(UiIntent::ConfirmMute);
    rig.ui(UiIntent::SetOption(SettingKey::VoiceCues, false));
    assert!(
        !rig.app.settings().voice_cues,
        "nothing safety-related is lost"
    );
    assert!(!sheet(&rig).visible);
}

#[test]
fn other_categories_switch_off_at_once() {
    let mut rig = rig();
    for category in VoiceCategory::ALL
        .iter()
        .filter(|&&c| c != VoiceCategory::ConnectionLost)
    {
        let index = VoiceCategory::ALL
            .iter()
            .position(|c| c == category)
            .and_then(|i| i32::try_from(i).ok())
            .expect("listed");
        rig.ui(UiIntent::SetVoiceMessage(index, true));
        rig.ui(UiIntent::SetVoiceMessage(index, false));
        assert!(
            !rig.app.settings().voice_messages.is_on(*category),
            "{category:?}"
        );
        assert!(!sheet(&rig).visible, "{category:?}");
    }
}

#[test]
fn other_cue_switches_change_at_once() {
    let mut rig = rig();
    for key in [
        SettingKey::Sounds,
        SettingKey::CountdownBeeps,
        SettingKey::LapSound,
    ] {
        rig.ui(UiIntent::SetOption(key, false));
        assert!(!sheet(&rig).visible, "{key:?}");
    }
    let s = rig.app.settings();
    assert!(!s.sounds && !s.countdown_beeps && !s.lap_sound);
}

#[test]
fn a_confirm_or_keep_without_a_sheet_changes_nothing() {
    let mut rig = rig();
    let before = rig.app.settings().clone();
    rig.ui(UiIntent::ConfirmMute);
    rig.ui(UiIntent::KeepCue);
    assert_eq!(rig.app.settings(), &before);
    assert!(!sheet(&rig).visible);
}

#[test]
fn a_second_confirm_changes_nothing_more() {
    let mut rig = rig();
    rig.ui(UiIntent::SetVoiceMessage(CONNECTION_LOST, false));
    rig.ui(UiIntent::ConfirmMute);
    rig.ui(UiIntent::SetVoiceMessage(CONNECTION_LOST, true));
    rig.ui(UiIntent::ConfirmMute);
    assert!(
        connection_lost_on(&rig),
        "the stale confirm does not switch it off"
    );
}
