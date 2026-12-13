//! The voice choice (Settings, "Voice"): stored and read back, downloads only when asked,
//! the voice before speaks until a picked one is there, and removal of the chosen voice.

use super::Rig;
use crate::model::settings::Settings;
use crate::model::voices::{TEST_SENTENCE, VoiceChoice, VoiceFailure, VoiceReport, VoiceStore};
use crate::model::{App, Command, Input, UiIntent};

use VoiceChoice::{Bryce, Cori, Joe, Kathleen, Linda, Norman, System};

/// The list as the user sees it: female voices, male voices, the system's.
const NAMES: [&str; 10] = [
    "Kathleen",
    "Linda",
    "Kristin",
    "Cori",
    "Joe",
    "Mike",
    "John",
    "Norman",
    "Bryce",
    "System voice",
];
/// The muted word beside each name.
const GROUPS: [&str; 10] = [
    "female", "female", "female", "female", "male", "male", "male", "male", "male", "",
];

/// A rig on a platform that speaks and offers the voices, with `ready` downloaded.
fn rig_with(settings: Settings, ready: &[VoiceChoice]) -> Rig {
    let mut rig = Rig::with(
        settings.clone(),
        None,
        fennecpace_sim::SimConfig::full_control(),
    );
    rig.app = App::new(super::agreed(settings), None)
        .with_voice(true)
        .with_voices(true, Some(Kathleen), ready);
    rig
}

fn rig(ready: &[VoiceChoice]) -> Rig {
    rig_with(Settings::default(), ready)
}

fn pick(rig: &mut Rig, voice: VoiceChoice) {
    rig.ui(UiIntent::SetVoice(
        i32::try_from(voice.index()).unwrap_or(-1),
    ));
}

fn used(rig: &Rig) -> Vec<VoiceChoice> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            Command::UseVoice(v) => Some(*v),
            _ => None,
        })
        .collect()
}

fn downloads(rig: &Rig) -> usize {
    rig.commands
        .iter()
        .filter(|c| matches!(c, Command::DownloadVoice(_)))
        .count()
}

fn store(rig: &Rig, voice: VoiceChoice) -> VoiceStore {
    rig.app.voice_stores[voice.index()]
}

#[test]
fn the_built_in_voice_is_the_default_and_speaks_at_start() {
    let rig = rig(&[]);
    assert_eq!(rig.app.speaking_voice(), Kathleen);
    let view = rig.view().settings;
    assert!(view.voices_shown);
    assert_eq!(view.voice_index, 0);
    assert_eq!(view.voice_options, NAMES);
    assert_eq!(view.voice_groups, GROUPS);
    assert_eq!(view.voice_status, "Built in");
    assert_eq!(view.voice_action, "");
}

#[test]
fn without_the_built_in_voice_the_row_is_hidden_and_the_system_speaks() {
    let mut rig = Rig::with(
        Settings::default(),
        None,
        fennecpace_sim::SimConfig::full_control(),
    );
    rig.app = App::new(super::agreed(Settings::default()), None)
        .with_voice(true)
        .with_voices(false, Some(Kathleen), &[]);
    assert!(!rig.view().settings.voices_shown);
    assert_eq!(rig.app.speaking_voice(), System);
    // A pick there changes nothing that speaks.
    pick(&mut rig, Joe);
    assert!(used(&rig).is_empty());
    rig.ui(UiIntent::VoiceAction);
    assert_eq!(downloads(&rig), 0);
}

#[test]
fn the_choice_is_stored_and_restored() {
    let mut rig = rig(&[]);
    pick(&mut rig, System);
    let saved = rig
        .commands
        .iter()
        .rev()
        .find_map(|c| match c {
            Command::SaveSettings(s) => Some(s.clone()),
            _ => None,
        })
        .expect("saved");
    assert_eq!(saved.voice, System);
    assert_eq!(used(&rig), [System]);
    let json = serde_json::to_string(&saved).expect("write");
    assert!(json.contains("\"voice\":\"system\""), "{json}");
    let back: Settings = serde_json::from_str(&json).expect("read");
    assert_eq!(back.voice, System);
    // The next start speaks with it at once.
    let rig = rig_with(back, &[]);
    assert_eq!(rig.app.speaking_voice(), System);
    assert_eq!(rig.view().settings.voice_index, 9);
}

#[test]
fn an_unknown_stored_voice_is_the_default() {
    let json = serde_json::to_string(&Settings::default())
        .expect("write")
        .replace("\"voice\":\"kathleen\"", "\"voice\":\"robot\"");
    assert!(json.contains("robot"));
    let back: Settings = serde_json::from_str(&json).expect("read");
    assert_eq!(back.voice, Kathleen);
}

#[test]
fn a_picked_voice_that_is_not_downloaded_waits_and_nothing_downloads_on_its_own() {
    let mut rig = rig(&[]);
    pick(&mut rig, Joe);
    assert_eq!(downloads(&rig), 0);
    assert!(used(&rig).is_empty(), "the voice before goes on");
    assert_eq!(rig.app.speaking_voice(), Kathleen);
    let view = rig.view().settings;
    assert_eq!(
        view.voice_status,
        "Not downloaded yet (63 MB). Until then: Kathleen"
    );
    assert_eq!(view.voice_action, "Download");
    // From the system's voice, the system's voice goes on.
    let mut rig = rig_with(
        Settings {
            voice: System,
            ..Settings::default()
        },
        &[],
    );
    pick(&mut rig, Linda);
    assert_eq!(rig.app.speaking_voice(), System);
    assert_eq!(rig.view().settings.voice_action, "Download");
}

#[test]
fn a_good_download_shows_progress_then_the_voice_speaks() {
    let mut rig = rig(&[]);
    pick(&mut rig, Joe);
    rig.ui(UiIntent::VoiceAction);
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::DownloadVoice(Joe)))
    );
    assert!(matches!(
        store(&rig, Joe),
        VoiceStore::Downloading { done: 0, .. }
    ));
    assert_eq!(rig.view().settings.voice_action, "Cancel");
    rig.input(Input::Voice(VoiceReport::Progress(
        Joe, 31_000_000, 62_000_000,
    )));
    assert_eq!(
        rig.view().settings.voice_status,
        "Downloading… 50%. Until then: Kathleen"
    );
    rig.input(Input::Voice(VoiceReport::Downloaded(Joe, Ok(()))));
    assert_eq!(store(&rig, Joe), VoiceStore::Ready);
    assert_eq!(used(&rig), [Joe]);
    let view = rig.view().settings;
    assert_eq!(view.voice_status, "Downloaded");
    assert_eq!(view.voice_action, "Remove");
}

#[test]
fn a_damaged_or_failed_download_keeps_the_voice_before() {
    for (failure, text) in [
        (
            VoiceFailure::Damaged,
            "The download was damaged; nothing was kept. Until then: Kathleen",
        ),
        (
            VoiceFailure::Failed,
            "The download failed; check the connection. Until then: Kathleen",
        ),
    ] {
        let mut rig = rig(&[]);
        pick(&mut rig, Joe);
        rig.ui(UiIntent::VoiceAction);
        rig.input(Input::Voice(VoiceReport::Downloaded(Joe, Err(failure))));
        assert_eq!(store(&rig, Joe), VoiceStore::Failed(failure));
        assert!(used(&rig).is_empty());
        assert_eq!(rig.app.speaking_voice(), Kathleen);
        let view = rig.view().settings;
        assert_eq!(view.voice_status, text);
        // It can be tried again.
        assert_eq!(view.voice_action, "Download");
        rig.ui(UiIntent::VoiceAction);
        assert_eq!(downloads(&rig), 2);
    }
}

#[test]
fn a_cancelled_download_is_as_if_never_started() {
    let mut rig = rig(&[]);
    pick(&mut rig, Linda);
    rig.ui(UiIntent::VoiceAction);
    rig.ui(UiIntent::VoiceAction);
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::CancelVoiceDownload(Linda)))
    );
    rig.input(Input::Voice(VoiceReport::Downloaded(
        Linda,
        Err(VoiceFailure::Cancelled),
    )));
    assert_eq!(store(&rig, Linda), VoiceStore::Missing);
    assert_eq!(rig.view().settings.voice_action, "Download");
    assert!(used(&rig).is_empty());
}

#[test]
fn removing_the_chosen_voice_hands_over_before_the_files_go() {
    let mut rig = rig_with(
        Settings {
            voice: Joe,
            ..Settings::default()
        },
        &[Joe],
    );
    assert_eq!(rig.app.speaking_voice(), Joe);
    rig.ui(UiIntent::VoiceAction);
    let tail: Vec<_> = rig
        .commands
        .iter()
        .filter(|c| matches!(c, Command::UseVoice(_) | Command::RemoveVoice(_)))
        .cloned()
        .collect();
    assert!(
        matches!(
            tail.as_slice(),
            [Command::UseVoice(Kathleen), Command::RemoveVoice(Joe)]
        ),
        "{tail:?}"
    );
    // The choice stays: it can be downloaded again.
    assert_eq!(rig.app.settings.voice, Joe);
    rig.input(Input::Voice(VoiceReport::Removed(Joe, true)));
    assert_eq!(store(&rig, Joe), VoiceStore::Missing);
    assert_eq!(rig.view().settings.voice_action, "Download");
    // Files that would not go: the voice counts as there again and speaks.
    let mut rig = rig_with(
        Settings {
            voice: Joe,
            ..Settings::default()
        },
        &[Joe],
    );
    rig.ui(UiIntent::VoiceAction);
    rig.input(Input::Voice(VoiceReport::Removed(Joe, false)));
    assert_eq!(store(&rig, Joe), VoiceStore::Ready);
    assert_eq!(rig.app.speaking_voice(), Joe);
}

#[test]
fn a_downloaded_voice_speaks_when_picked_and_the_system_voice_at_once() {
    let mut rig = rig(&[Linda]);
    pick(&mut rig, Linda);
    pick(&mut rig, System);
    pick(&mut rig, Kathleen);
    assert_eq!(used(&rig), [Linda, System, Kathleen]);
    // The system's voice and the built-in one have no button.
    pick(&mut rig, System);
    rig.ui(UiIntent::VoiceAction);
    assert_eq!(downloads(&rig), 0);
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::RemoveVoice(_)))
    );
}

#[test]
fn test_says_one_sentence_at_the_cue_volume() {
    let mut rig = rig(&[]);
    rig.ui(UiIntent::TestVoice);
    assert!(rig.commands.iter().any(
        |c| matches!(c, Command::Speak(text, v) if text == TEST_SENTENCE && *v == rig.app.settings.volume)
    ));
    // A platform without speech says nothing.
    let mut rig = Rig::with(
        Settings::default(),
        None,
        fennecpace_sim::SimConfig::full_control(),
    );
    rig.ui(UiIntent::TestVoice);
    assert!(!rig.commands.iter().any(|c| matches!(c, Command::Speak(..))));
}

#[test]
fn an_out_of_range_pick_changes_nothing() {
    let mut rig = rig(&[]);
    rig.ui(UiIntent::SetVoice(10));
    rig.ui(UiIntent::SetVoice(-1));
    assert_eq!(rig.app.settings.voice, Kathleen);
    assert!(rig.commands.is_empty());
}

/// A rig as on Android: no voice ships with the app, the default is the system's voice.
fn phone(ready: &[VoiceChoice]) -> Rig {
    let settings = Settings {
        voice: VoiceChoice::default_for(None),
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings.clone(),
        None,
        fennecpace_sim::SimConfig::full_control(),
    );
    rig.app = App::new(super::agreed(settings), None)
        .with_voice(true)
        .with_voices(true, None, ready);
    rig
}

#[test]
fn on_the_phone_the_row_is_shown_with_the_system_voice_picked() {
    let rig = phone(&[]);
    assert_eq!(rig.app.speaking_voice(), System);
    let view = rig.view().settings;
    assert!(view.voices_shown);
    assert_eq!(view.voice_index, 9);
    assert_eq!(view.voice_options, NAMES);
    assert_eq!(view.voice_groups, GROUPS);
    assert_eq!(view.voice_status, "The device's own speech");
    assert_eq!(view.voice_action, "");
}

#[test]
fn on_the_phone_kathleen_is_downloaded_on_a_tap_and_removed_again() {
    let mut rig = phone(&[]);
    pick(&mut rig, Kathleen);
    // Picking downloads nothing: the system's voice goes on until Download is tapped.
    assert_eq!(downloads(&rig), 0);
    assert!(used(&rig).is_empty());
    let view = rig.view().settings;
    assert_eq!(
        view.voice_status,
        "Not downloaded yet (63 MB). Until then: System voice"
    );
    assert_eq!(view.voice_action, "Download");
    rig.ui(UiIntent::VoiceAction);
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::DownloadVoice(Kathleen)))
    );
    rig.input(Input::Voice(VoiceReport::Downloaded(Kathleen, Ok(()))));
    assert_eq!(used(&rig), [Kathleen]);
    let view = rig.view().settings;
    assert_eq!(view.voice_status, "Downloaded");
    assert_eq!(view.voice_action, "Remove");
    // Remove: the system's voice takes over before the files go.
    rig.ui(UiIntent::VoiceAction);
    let tail: Vec<_> = rig
        .commands
        .iter()
        .filter(|c| matches!(c, Command::UseVoice(_) | Command::RemoveVoice(_)))
        .cloned()
        .collect();
    assert!(
        matches!(
            tail.as_slice(),
            [
                Command::UseVoice(Kathleen),
                Command::UseVoice(System),
                Command::RemoveVoice(Kathleen)
            ]
        ),
        "{tail:?}"
    );
    rig.input(Input::Voice(VoiceReport::Removed(Kathleen, true)));
    assert_eq!(rig.view().settings.voice_action, "Download");
}

#[test]
fn on_the_phone_a_downloaded_kathleen_is_found_at_start() {
    let rig = phone(&[Kathleen]);
    // Still the system's voice until Kathleen is picked.
    assert_eq!(rig.app.speaking_voice(), System);
    let mut rig = rig;
    pick(&mut rig, Kathleen);
    assert_eq!(used(&rig), [Kathleen]);
    assert_eq!(rig.view().settings.voice_status, "Downloaded");
}

#[test]
fn on_the_phone_a_missing_voice_falls_back_to_the_one_before_never_to_kathleen() {
    let mut rig = phone(&[Kathleen]);
    // Joe picked but not downloaded: the voice before (the system's) goes on, though Kathleen
    // is downloaded; there is no built-in voice to fall back on.
    pick(&mut rig, Joe);
    assert_eq!(rig.app.speaking_voice(), System);
    assert_eq!(
        rig.view().settings.voice_status,
        "Not downloaded yet (63 MB). Until then: System voice"
    );
}

/// A newer voice goes the way Joe does on the desktop: picked, it waits with the built-in voice
/// speaking; downloaded, it speaks; removed, the built-in voice takes over. Another voice's
/// download goes on meanwhile and is kept.
#[test]
fn a_newer_voice_downloads_speaks_and_is_removed_like_joe() {
    let mut rig = rig(&[]);
    pick(&mut rig, Cori);
    assert_eq!(rig.app.speaking_voice(), Kathleen);
    let view = rig.view().settings;
    assert_eq!(view.voice_index, 3);
    assert_eq!(
        view.voice_status,
        "Not downloaded yet (63 MB). Until then: Kathleen"
    );
    assert_eq!(view.voice_action, "Download");
    rig.ui(UiIntent::VoiceAction);
    // Bryce too, while Cori's download runs.
    pick(&mut rig, Bryce);
    assert_eq!(
        rig.view().settings.voice_status,
        "Not downloaded yet (64 MB). Until then: Kathleen"
    );
    rig.ui(UiIntent::VoiceAction);
    assert!(matches!(store(&rig, Cori), VoiceStore::Downloading { .. }));
    assert!(matches!(store(&rig, Bryce), VoiceStore::Downloading { .. }));
    rig.input(Input::Voice(VoiceReport::Downloaded(Cori, Ok(()))));
    assert_eq!(store(&rig, Cori), VoiceStore::Ready);
    // Bryce is chosen and still coming: the voice before goes on.
    assert_eq!(rig.app.speaking_voice(), Kathleen);
    rig.input(Input::Voice(VoiceReport::Downloaded(Bryce, Ok(()))));
    assert_eq!(rig.app.speaking_voice(), Bryce);
    pick(&mut rig, Cori);
    assert_eq!(rig.app.speaking_voice(), Cori);
    assert_eq!(rig.view().settings.voice_action, "Remove");
    rig.ui(UiIntent::VoiceAction);
    let tail: Vec<_> = rig
        .commands
        .iter()
        .filter(|c| matches!(c, Command::RemoveVoice(_)))
        .cloned()
        .collect();
    assert!(
        matches!(tail.as_slice(), [Command::RemoveVoice(Cori)]),
        "{tail:?}"
    );
    rig.input(Input::Voice(VoiceReport::Removed(Cori, true)));
    assert_eq!(store(&rig, Cori), VoiceStore::Missing);
    assert_eq!(store(&rig, Bryce), VoiceStore::Ready);
    // Cori gone: the built-in voice speaks, Bryce stays downloaded.
    assert_eq!(rig.app.speaking_voice(), Kathleen);
    pick(&mut rig, Bryce);
    assert_eq!(rig.app.speaking_voice(), Bryce);
}

/// On the phone a newer voice that goes away hands over to the system's voice.
#[test]
fn on_the_phone_a_newer_voice_falls_back_to_the_system_voice() {
    let mut rig = phone(&[Norman]);
    pick(&mut rig, Norman);
    assert_eq!(rig.app.speaking_voice(), Norman);
    rig.ui(UiIntent::VoiceAction);
    rig.input(Input::Voice(VoiceReport::Removed(Norman, true)));
    assert_eq!(rig.app.speaking_voice(), System);
    assert_eq!(
        rig.view().settings.voice_status,
        "Not downloaded yet (64 MB). Until then: System voice"
    );
}

#[test]
fn an_unknown_stored_voice_is_the_default_on_the_phone_too() {
    let json = serde_json::to_string(&Settings::default())
        .expect("write")
        .replace("\"voice\":\"kathleen\"", "\"voice\":\"robot\"");
    let back: Settings = serde_json::from_str(&json).expect("read");
    // This build's default; on the phone the same rule gives the system's voice.
    assert_eq!(back.voice, VoiceChoice::default());
    assert_eq!(VoiceChoice::default_for(None), System);
}
