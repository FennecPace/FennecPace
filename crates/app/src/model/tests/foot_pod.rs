//! "Send speed to a watch" (feature `foot-pod`) end to end: when the platform's pod is started
//! and stopped, what is sent and when, the status line, the setting, and that the pod never
//! changes what the treadmill is sent.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};

use fennecpace_ble::rsc::{Measurement, distance_metres, speed_centi_kmh};
use fennecpace_scan::runlog::Record;
use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::foot_pod::{
    MAX_NOTE_CHARS, NOTE_BURST, NOTE_REFILL, PodHint, PodState, TEXT_ABOUT, TEXT_CONNECTED,
    TEXT_HINT_PAIRED_IDLE, TEXT_HINT_PAIRED_IDLE_TITLE, TEXT_LIMIT, TEXT_LIMIT_COMPUTER,
    TEXT_LIMIT_PHONE, TEXT_NO_TREADMILL, TEXT_OFF, TEXT_PERMISSION, TEXT_SENDING, TEXT_UNAVAILABLE,
    TEXT_WAITING, WatchTone,
};
use crate::model::settings::Settings;
use crate::model::view::RunMode;
use crate::model::{App, Command, Input, SimOp, UiIntent};
use crate::runlog::{Msg, Shared, Sink, Tap};

const ENV: &str = "simulated-treadmill,foot-pod";

fn pod_settings() -> Settings {
    Settings {
        foot_pod: true,
        ..Settings::default()
    }
}

/// A rig whose platform has (`available`) or has not a foot pod, not connected yet.
fn rig(settings: Settings, env: &str, available: bool) -> Rig {
    let mut rig = Rig::with(settings.clone(), Some(env), SimConfig::full_control());
    rig.app = App::new(super::agreed(settings), Some(env)).with_foot_pod(available);
    rig
}

/// The flag, the setting and a pod: the usual rig.
fn pod_rig() -> Rig {
    rig(pod_settings(), ENV, true)
}

fn starts(commands: &[Command]) -> usize {
    commands
        .iter()
        .filter(|c| **c == Command::FootPodStart)
        .count()
}

fn stops(commands: &[Command]) -> usize {
    commands
        .iter()
        .filter(|c| **c == Command::FootPodStop)
        .count()
}

/// Every measurement handed to the platform, decoded.
fn sent(commands: &[Command]) -> Vec<Measurement> {
    commands
        .iter()
        .filter_map(|c| match c {
            Command::FootPodSend(bytes) => Some(Measurement::decode(bytes).expect("a measurement")),
            _ => None,
        })
        .collect()
}

fn pod_commands(commands: &[Command]) -> usize {
    commands
        .iter()
        .filter(|c| {
            matches!(
                c,
                Command::FootPodStart | Command::FootPodStop | Command::FootPodSend(_)
            )
        })
        .count()
}

/// Connected, the platform's pod advertising and the watch subscribed.
fn subscribed() -> Rig {
    let mut rig = pod_rig();
    rig.connect();
    rig.input(Input::FootPod(PodState::Advertising));
    rig.input(Input::FootPod(PodState::Connected));
    rig.input(Input::FootPod(PodState::Subscribed));
    rig
}

fn status(rig: &Rig) -> (String, WatchTone, String) {
    let watch = rig.view().connection.watch;
    (watch.status, watch.tone, watch.action)
}

// --- nothing is sent ---------------------------------------------------------------------------

#[test]
fn the_setting_alone_starts_the_pod_without_a_flag() {
    let mut rig = rig(pod_settings(), "simulated-treadmill", true);
    assert!(
        rig.view().connection.watch.enabled,
        "the card is always there"
    );
    rig.connect();
    assert_eq!(starts(&rig.commands), 1);
}

#[test]
fn nothing_starts_or_is_sent_with_the_setting_off() {
    let mut rig = rig(Settings::default(), ENV, true);
    rig.connect();
    rig.input(Input::FootPod(PodState::Subscribed));
    rig.advance(secs(5));
    assert_eq!(pod_commands(&rig.commands), 0);
    assert_eq!(status(&rig).0, TEXT_OFF);
}

#[test]
fn nothing_starts_or_is_sent_without_a_platform_pod() {
    let mut rig = rig(pod_settings(), ENV, false);
    rig.connect();
    rig.input(Input::FootPod(PodState::Subscribed));
    rig.advance(secs(5));
    assert_eq!(pod_commands(&rig.commands), 0);
    let watch = rig.view().connection.watch;
    assert!(watch.enabled && !watch.available && !watch.on);
    assert_eq!(watch.status, TEXT_UNAVAILABLE);
}

#[test]
fn the_switch_does_nothing_without_a_platform_pod() {
    let mut rig = rig(Settings::default(), ENV, false);
    rig.ui(UiIntent::SwitchFootPod(true));
    assert!(!rig.app.settings().foot_pod);
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::SaveSettings(_)))
    );
}

#[test]
fn nothing_is_sent_before_the_watch_subscribed() {
    let mut rig = pod_rig();
    rig.connect();
    assert_eq!(starts(&rig.commands), 1);
    rig.input(Input::FootPod(PodState::Advertising));
    rig.advance(secs(3));
    rig.input(Input::FootPod(PodState::Connected));
    rig.advance(secs(3));
    assert!(sent(&rig.commands).is_empty());
}

#[test]
fn nothing_is_sent_after_the_watch_left() {
    let mut rig = subscribed();
    rig.advance(secs(2));
    rig.input(Input::FootPod(PodState::Advertising));
    let from = rig.commands.len();
    rig.advance(secs(5));
    assert!(sent(&rig.commands[from..]).is_empty());
}

// --- when the pod runs -------------------------------------------------------------------------

#[test]
fn the_pod_runs_only_while_a_treadmill_is_connected() {
    let mut rig = pod_rig();
    rig.advance(secs(2));
    assert_eq!(starts(&rig.commands), 0, "no treadmill yet");
    assert_eq!(status(&rig).0, TEXT_NO_TREADMILL);
    rig.connect();
    assert_eq!(starts(&rig.commands), 1);
    assert_eq!(status(&rig).0, TEXT_WAITING);
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    assert_eq!(stops(&rig.commands), 1);
    assert_eq!(status(&rig).0, TEXT_NO_TREADMILL);
}

#[test]
fn a_lost_treadmill_link_keeps_the_pod_running() {
    let mut rig = subscribed();
    rig.advance(secs(2));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    assert_eq!(stops(&rig.commands), 0);
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(5));
    assert_eq!(starts(&rig.commands), 1, "started once, never restarted");
    assert_eq!(stops(&rig.commands), 0);
}

#[test]
fn switching_the_setting_starts_and_stops_the_pod_and_saves_it() {
    let mut rig = rig(Settings::default(), ENV, true);
    rig.connect();
    rig.ui(UiIntent::SwitchFootPod(true));
    assert!(rig.app.settings().foot_pod);
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::SaveSettings(settings) if settings.foot_pod))
    );
    assert_eq!(starts(&rig.commands), 1);
    rig.ui(UiIntent::SwitchFootPod(false));
    assert_eq!(stops(&rig.commands), 1);
    assert_eq!(status(&rig).0, TEXT_OFF);
}

#[test]
fn the_old_flag_key_is_no_second_switch() {
    let mut rig = rig(pod_settings(), "simulated-treadmill", true);
    rig.connect();
    assert_eq!(starts(&rig.commands), 1);
    rig.ui(UiIntent::SetFeature("foot-pod".to_owned(), false));
    assert_eq!(stops(&rig.commands), 0);
}

// --- what is sent ------------------------------------------------------------------------------

#[test]
fn one_measurement_a_second_while_subscribed() {
    let mut rig = subscribed();
    let from = rig.commands.len();
    rig.advance(secs(10));
    let count = sent(&rig.commands[from..]).len();
    assert!((10..=11).contains(&count), "{count} in 10 s");
    for m in sent(&rig.commands[from..]) {
        assert_eq!(m.cadence, 0);
        assert_eq!(m.stride_length, None);
        assert!(m.total_distance.is_some());
    }
}

#[test]
fn the_measured_speed_is_sent_and_running_from_eight_kmh() {
    let mut rig = subscribed();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(20));
    let last = *sent(&rig.commands).last().expect("sent");
    let shown = rig.view().run.telemetry.speed;
    assert_eq!(shown, 1000);
    assert_eq!(speed_centi_kmh(last.speed), 1000);
    assert!(last.running);
    rig.ui(UiIntent::RequestSpeed(600));
    rig.advance(secs(20));
    let last = *sent(&rig.commands).last().expect("sent");
    assert_eq!(speed_centi_kmh(last.speed), 600);
    assert!(!last.running, "walking below 8 km/h");
}

#[test]
fn speed_zero_while_the_treadmill_link_is_lost() {
    let mut rig = subscribed();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(20));
    assert!(sent(&rig.commands).last().is_some_and(|m| m.speed > 0));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    let from = rig.commands.len();
    rig.advance(secs(5));
    let during = sent(&rig.commands[from..]);
    assert!(!during.is_empty());
    assert!(
        during.iter().all(|m| m.speed == 0 && !m.running),
        "{during:?}"
    );
}

#[test]
fn heart_rate_is_never_sent() {
    // Nothing in a measurement can hold it: four octets and the total distance, always.
    let mut rig = subscribed();
    rig.advance(secs(3));
    for c in &rig.commands {
        if let Command::FootPodSend(bytes) = c {
            assert_eq!(bytes.len(), 8);
            assert_eq!(bytes[0] & !0x06, 0, "only distance and status flags");
        }
    }
}

#[test]
fn the_distance_continues_across_pause_stop_and_a_new_run() {
    let mut rig = subscribed();
    let total = |rig: &Rig| {
        sent(&rig.commands)
            .last()
            .and_then(|m| m.total_distance)
            .map(distance_metres)
            .expect("a measurement with distance")
    };
    rig.advance(secs(2));
    assert_eq!(total(&rig), 0, "0 before the first run");

    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(60));
    let running = total(&rig);
    assert!(running > 100, "{running}");
    assert_eq!(
        i32::try_from(running).expect("small"),
        rig.view().run.telemetry.distance_m,
        "the run's distance as shown"
    );

    rig.ui(UiIntent::Pause);
    rig.advance(secs(10));
    let paused = total(&rig);
    assert!(paused >= running);
    rig.ui(UiIntent::Resume);
    rig.advance(secs(30));
    let resumed = total(&rig);
    assert!(resumed > paused, "continues after the pause");

    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    assert_eq!(rig.view().run.mode, RunMode::None);
    let first_run = total(&rig);
    assert!(first_run >= resumed);
    rig.advance(secs(5));
    assert_eq!(total(&rig), first_run, "holds between runs");

    // The summary of the first run is closed before the next one can start.
    rig.ui(UiIntent::FinishRun);
    assert_eq!(total(&rig), first_run, "holds after the summary is closed");
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(30));
    let second = total(&rig);
    let second_run = u32::try_from(rig.view().run.telemetry.distance_m).expect("positive");
    assert!(second_run > 0);
    assert_eq!(
        second,
        first_run + second_run,
        "a new run adds to the total"
    );

    // The total never went down.
    let totals: Vec<u32> = sent(&rig.commands)
        .iter()
        .filter_map(|m| m.total_distance)
        .collect();
    assert!(totals.windows(2).all(|w| w[0] <= w[1]));
}

// --- status line -------------------------------------------------------------------------------

#[test]
fn the_status_follows_what_the_platform_reports() {
    let mut rig = pod_rig();
    rig.connect();
    let cases = [
        (PodState::Advertising, TEXT_WAITING, WatchTone::Waiting, ""),
        (
            PodState::Connected,
            TEXT_CONNECTED,
            WatchTone::Connected,
            "",
        ),
        (PodState::Subscribed, TEXT_SENDING, WatchTone::Sending, ""),
        (
            PodState::PermissionRefused,
            TEXT_PERMISSION,
            WatchTone::Attention,
            "Allow",
        ),
        (
            PodState::Unavailable("Bluetooth is off".to_owned()),
            "Not available",
            WatchTone::Attention,
            "Try again",
        ),
        (
            PodState::Failed("advertising failed (code 3)".to_owned()),
            "Failed",
            WatchTone::Attention,
            "Try again",
        ),
        (PodState::Off, TEXT_WAITING, WatchTone::Waiting, ""),
    ];
    for (state, text, tone, action) in cases {
        rig.input(Input::FootPod(state));
        assert_eq!(status(&rig), (text.to_owned(), tone, action.to_owned()));
    }
}

#[test]
fn the_platform_reason_comes_apart_from_the_status() {
    let mut rig = pod_rig();
    rig.connect();
    let cases = [
        (
            PodState::Unavailable("Bluetooth is off".to_owned()),
            "Bluetooth is off",
        ),
        (
            PodState::Failed("advertising failed (code 3)".to_owned()),
            "advertising failed (code 3)",
        ),
        // No reason given: none shown.
        (PodState::Failed(String::new()), ""),
        // Other states carry none.
        (PodState::PermissionRefused, ""),
        (PodState::Subscribed, ""),
    ];
    for (state, reason) in cases {
        rig.input(Input::FootPod(state));
        assert_eq!(rig.view().connection.watch.reason, reason);
    }
}

#[test]
fn retry_after_a_refused_permission_asks_the_platform_again() {
    let mut rig = pod_rig();
    rig.connect();
    rig.input(Input::FootPod(PodState::PermissionRefused));
    rig.ui(UiIntent::RetryFootPod);
    assert_eq!(starts(&rig.commands), 2);
    assert_eq!(status(&rig).0, TEXT_WAITING);
    // Retry while all is well asks nothing.
    rig.input(Input::FootPod(PodState::Advertising));
    rig.ui(UiIntent::RetryFootPod);
    assert_eq!(starts(&rig.commands), 2);
}

#[test]
fn a_report_after_the_pod_was_stopped_is_ignored() {
    let mut rig = subscribed();
    rig.ui(UiIntent::SwitchFootPod(false));
    rig.input(Input::FootPod(PodState::Subscribed));
    rig.advance(secs(3));
    assert_eq!(status(&rig).0, TEXT_OFF);
    let after_stop = rig
        .commands
        .iter()
        .rposition(|c| *c == Command::FootPodStop)
        .expect("stopped");
    assert!(sent(&rig.commands[after_stop..]).is_empty());
}

// --- setting -----------------------------------------------------------------------------------

#[test]
fn the_setting_round_trips_under_its_key() {
    let json = serde_json::to_value(pod_settings()).expect("serialize");
    assert_eq!(json["foot-pod"], serde_json::Value::Bool(true));
    let back: Settings = serde_json::from_value(json).expect("deserialize");
    assert!(back.foot_pod);
}

#[test]
fn a_settings_file_without_the_key_reads_as_off() {
    let settings: Settings = serde_json::from_str(r#"{"lap-sound":false}"#).expect("read");
    assert!(!settings.foot_pod);
    let settings: Settings = serde_json::from_str("{}").expect("read");
    assert!(!settings.foot_pod);
}

// --- the hint: a paired device is linked and makes no request --------------------------------

const PAIRED_IDLE: Input = Input::FootPodHint(Some(PodHint::PairedLinkIdle));

/// Connected, the platform's pod advertising, and the hint given.
fn hinted() -> Rig {
    let mut rig = pod_rig();
    rig.connect();
    rig.input(Input::FootPod(PodState::Advertising));
    rig.input(PAIRED_IDLE);
    rig
}

fn hint_shown(rig: &Rig) -> bool {
    let watch = rig.view().connection.watch;
    assert_eq!(
        watch.hint_title.is_empty(),
        watch.hint.is_empty(),
        "title and text come together"
    );
    !watch.hint.is_empty()
}

#[test]
fn the_hint_reaches_the_watch_section_and_keeps_the_status() {
    let rig = hinted();
    let watch = rig.view().connection.watch;
    assert_eq!(watch.hint_title, TEXT_HINT_PAIRED_IDLE_TITLE);
    assert_eq!(watch.hint, TEXT_HINT_PAIRED_IDLE);
    // Not a state: still advertising and waiting for the watch.
    assert_eq!(rig.app.foot_pod.state(), &PodState::Advertising);
    assert_eq!(
        status(&rig),
        (TEXT_WAITING.to_owned(), WatchTone::Waiting, String::new())
    );
}

#[test]
fn no_hint_without_one_from_the_platform() {
    let mut rig = pod_rig();
    rig.connect();
    rig.input(Input::FootPod(PodState::Advertising));
    rig.input(Input::FootPod(PodState::Connected));
    assert!(!hint_shown(&rig));
}

#[test]
fn the_hint_clears_when_the_platform_clears_it() {
    let mut rig = hinted();
    rig.input(Input::FootPodHint(None));
    assert!(!hint_shown(&rig));
}

#[test]
fn the_hint_clears_when_a_watch_subscribes() {
    let mut rig = hinted();
    rig.input(Input::FootPod(PodState::Subscribed));
    assert!(!hint_shown(&rig));
    assert_eq!(rig.app.foot_pod.hint(), None);
    // A watch that leaves again does not bring it back; only the platform could.
    rig.input(Input::FootPod(PodState::Advertising));
    assert!(!hint_shown(&rig));
}

#[test]
fn a_hint_while_a_watch_is_subscribed_is_ignored() {
    let mut rig = subscribed();
    rig.input(PAIRED_IDLE);
    assert!(!hint_shown(&rig));
    assert_eq!(rig.app.foot_pod.hint(), None);
}

#[test]
fn the_hint_clears_when_the_pod_stops() {
    let mut rig = hinted();
    rig.ui(UiIntent::SwitchFootPod(false));
    assert!(!hint_shown(&rig));
    // Started again: a new start begins without a hint.
    rig.ui(UiIntent::SwitchFootPod(true));
    rig.input(Input::FootPod(PodState::Advertising));
    assert!(!hint_shown(&rig));
}

#[test]
fn the_hint_clears_when_the_treadmill_goes() {
    let mut rig = hinted();
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    assert!(!hint_shown(&rig));
    assert_eq!(rig.app.foot_pod.hint(), None);
}

#[test]
fn the_hint_clears_on_a_retry() {
    let mut rig = hinted();
    rig.input(Input::FootPod(PodState::Failed(
        "advertising failed".to_owned(),
    )));
    rig.ui(UiIntent::RetryFootPod);
    assert!(!hint_shown(&rig));
}

#[test]
fn a_hint_before_the_start_or_after_the_stop_is_ignored() {
    let mut rig = pod_rig();
    rig.input(PAIRED_IDLE);
    assert_eq!(rig.app.foot_pod.hint(), None);
    rig.connect();
    rig.ui(UiIntent::SwitchFootPod(false));
    rig.input(PAIRED_IDLE);
    assert_eq!(rig.app.foot_pod.hint(), None);
    assert!(!hint_shown(&rig));
}

#[test]
fn no_hint_is_shown_with_the_switch_off() {
    let mut rig = rig(Settings::default(), "simulated-treadmill", true);
    rig.connect();
    rig.input(Input::FootPod(PodState::Advertising));
    rig.input(PAIRED_IDLE);
    assert!(!hint_shown(&rig));
    assert_eq!(pod_commands(&rig.commands), 0);
}

#[test]
fn the_hint_changes_no_state_and_sends_nothing() {
    let mut rig = pod_rig();
    rig.connect();
    rig.input(Input::FootPod(PodState::Advertising));
    let before = rig.commands.len();
    rig.input(PAIRED_IDLE);
    rig.input(Input::FootPodHint(None));
    rig.input(PAIRED_IDLE);
    assert_eq!(
        rig.commands.len(),
        before,
        "a hint asks nothing of the driver"
    );
    rig.advance(secs(3));
    assert!(sent(&rig.commands).is_empty());
}

#[test]
fn the_hint_and_its_clearing_reach_the_session_log() {
    let (mut rig, incoming) = logging_rig();
    rig.input(Input::FootPod(PodState::Advertising));
    rig.input(PAIRED_IDLE);
    // The same hint again: no second note.
    rig.input(PAIRED_IDLE);
    rig.input(Input::FootPodHint(None));
    assert_eq!(
        notes(&incoming),
        [
            "foot pod: started",
            "foot pod: advertising",
            "foot pod: hint shown: a paired device is linked and makes no request",
            "foot pod: hint cleared",
        ]
    );
}

#[test]
fn the_phone_says_its_own_watch_cannot_use_it_and_a_computer_does_not() {
    assert!(TEXT_LIMIT_COMPUTER.is_empty());
    assert_ne!(TEXT_LIMIT_PHONE, TEXT_LIMIT_COMPUTER);
    assert!(TEXT_LIMIT_PHONE.contains("paired with this phone through its own app"));
    assert!(TEXT_LIMIT_PHONE.contains("a computer or another phone"));
    let expected = if cfg!(target_os = "android") {
        TEXT_LIMIT_PHONE
    } else {
        TEXT_LIMIT_COMPUTER
    };
    assert_eq!(TEXT_LIMIT, expected);
    let rig = pod_rig();
    let watch = rig.view().connection.watch;
    assert_eq!(watch.limit, expected);
    assert_eq!(watch.about, TEXT_ABOUT);
}

// --- session log -------------------------------------------------------------------------------

#[test]
fn the_session_log_notes_what_the_pod_did_and_no_device() {
    let (records, incoming) = sync_channel(100_000);
    let mut sink = Some(Sink {
        records,
        shared: Arc::new(Shared::default()),
        done: None,
    });
    let settings = Settings {
        record_logs: true,
        ..pod_settings()
    };
    let mut rig = rig(settings, "simulated-treadmill,foot-pod,run-log", true);
    rig.tap = Tap::new(Box::new(move || sink.take()));
    rig.connect();
    rig.input(Input::FootPod(PodState::Advertising));
    rig.input(Input::FootPod(PodState::Subscribed));
    rig.ui(UiIntent::SwitchFootPod(false));
    let notes = notes(&incoming);
    assert_eq!(
        notes,
        [
            "foot pod: started",
            "foot pod: advertising",
            "foot pod: watch subscribed",
            "foot pod: stopped",
        ]
    );
}

/// A pod rig whose session log records, connected (the pod started), and the log's records.
fn logging_rig() -> (Rig, Receiver<Msg>) {
    let (records, incoming) = sync_channel(100_000);
    let mut sink = Some(Sink {
        records,
        shared: Arc::new(Shared::default()),
        done: None,
    });
    let settings = Settings {
        record_logs: true,
        ..pod_settings()
    };
    let mut rig = rig(settings, "simulated-treadmill,foot-pod,run-log", true);
    rig.tap = Tap::new(Box::new(move || sink.take()));
    rig.connect();
    (rig, incoming)
}

#[test]
fn a_platform_note_reaches_the_session_log_scrubbed() {
    let (mut rig, incoming) = logging_rig();
    rig.input(Input::FootPod(PodState::Advertising));
    rig.input(Input::FootPodNote(
        "device 1 connected (status 0)".to_owned(),
    ));
    // Should the platform ever let an address slip through, the journal scrubs it.
    rig.input(Input::FootPodNote(
        "device 2 at AA:BB:CC:DD:EE:FF disconnected (status 8, made no request)".to_owned(),
    ));
    assert_eq!(
        notes(&incoming),
        [
            "foot pod: started",
            "foot pod: advertising",
            "foot pod: device 1 connected (status 0)",
            "foot pod: device 2 at redacted disconnected (status 8, made no request)",
        ]
    );
}

#[test]
fn a_platform_note_changes_no_state_and_sends_nothing() {
    let mut with = pod_rig();
    with.connect();
    with.input(Input::FootPod(PodState::Advertising));
    let mut without = pod_rig();
    without.connect();
    without.input(Input::FootPod(PodState::Advertising));

    let before = with.commands.len();
    for i in 0..10 {
        with.input(Input::FootPodNote(format!(
            "device {i} connected (status 0)"
        )));
    }
    assert_eq!(
        with.commands.len(),
        before,
        "a note asks nothing of the driver"
    );
    assert_eq!(status(&with), status(&without));
    assert_eq!(status(&with).0, TEXT_WAITING);
    assert_eq!(with.app.foot_pod.state(), &PodState::Advertising);
    with.advance(secs(3));
    without.advance(secs(3));
    assert_eq!(
        pod_commands(&with.commands),
        pod_commands(&without.commands)
    );
    assert_eq!(status(&with), status(&without));
}

#[test]
fn a_platform_note_without_the_session_log_goes_nowhere() {
    let mut rig = pod_rig();
    rig.connect();
    rig.input(Input::FootPodNote("device 1 MTU 247".to_owned()));
    assert_eq!(rig.app.foot_pod.state(), &PodState::Off);
    assert_eq!(starts(&rig.commands), 1);
}

#[test]
fn a_note_before_the_start_or_after_the_stop_is_ignored() {
    let (mut rig, incoming) = logging_rig();
    rig.ui(UiIntent::SwitchFootPod(false));
    rig.input(Input::FootPodNote("advertising stopped".to_owned()));
    assert_eq!(notes(&incoming), ["foot pod: started", "foot pod: stopped"]);
}

#[test]
fn notes_are_cut_at_the_longest_note() {
    let (mut rig, incoming) = logging_rig();
    rig.input(Input::FootPodNote("x".repeat(MAX_NOTE_CHARS)));
    rig.input(Input::FootPodNote("y".repeat(MAX_NOTE_CHARS + 1)));
    rig.input(Input::FootPodNote(String::new()));
    let notes = notes(&incoming);
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert_eq!(
        notes[1],
        format!("foot pod: {}", "x".repeat(MAX_NOTE_CHARS))
    );
    assert_eq!(
        notes[2],
        format!("foot pod: {}", "y".repeat(MAX_NOTE_CHARS))
    );
    assert_eq!(notes[3], "foot pod: ");
}

#[test]
fn the_rate_limit_holds_a_flood_back_and_says_how_much() {
    let (mut rig, incoming) = logging_rig();
    let burst = usize::try_from(NOTE_BURST).expect("fits");
    // The whole burst passes, one more is held back.
    for i in 0..=burst {
        rig.input(Input::FootPodNote(format!("note {i}")));
    }
    let first = notes(&incoming);
    assert_eq!(first.len(), 1 + burst, "started, then the burst");
    assert_eq!(first[burst], format!("foot pod: note {}", burst - 1));

    // A flood while the budget is empty: all held back.
    for _ in 0..1000 {
        rig.input(Input::FootPodNote("flood".to_owned()));
    }
    assert!(notes(&incoming).is_empty());

    // Time gives notes back: one per refill, and the first says how many were held back.
    rig.advance(NOTE_REFILL * 2);
    rig.input(Input::FootPodNote("after".to_owned()));
    rig.input(Input::FootPodNote("again".to_owned()));
    rig.input(Input::FootPodNote("one too many".to_owned()));
    assert_eq!(
        notes(&incoming),
        [
            "foot pod: 1001 notes held back (too many)",
            "foot pod: after",
            "foot pod: again",
        ]
    );
}

#[test]
fn the_rate_limit_budget_never_grows_past_the_burst() {
    let (mut rig, incoming) = logging_rig();
    let burst = usize::try_from(NOTE_BURST).expect("fits");
    // A long quiet time does not save up more than the burst.
    rig.advance(NOTE_REFILL * (NOTE_BURST * 3));
    for i in 0..burst + 5 {
        rig.input(Input::FootPodNote(format!("note {i}")));
    }
    let notes = notes(&incoming);
    assert_eq!(notes.len(), 1 + burst, "started, then the burst only");
}

fn notes(incoming: &Receiver<Msg>) -> Vec<String> {
    incoming
        .try_iter()
        .filter_map(|msg| match msg {
            Msg::Record {
                record: Record::Note(note),
                ..
            } if note.text.starts_with("foot pod") => Some(note.text),
            _ => None,
        })
        .collect()
}

// --- safety ------------------------------------------------------------------------------------

/// Safety tripwire: the foot pod's code (codec, model, platform link, the Android and Linux
/// sides, the dev tool's pod) holds nothing that could reach the treadmill's control point or
/// its controller.
#[test]
fn the_foot_pod_only_sends_out() {
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = app.join("..").join("..");
    let files = [
        app.join("src").join("foot_pod.rs"),
        app.join("src").join("model").join("foot_pod.rs"),
        root.join("crates").join("ble").join("src").join("rsc.rs"),
        // The Linux peripheral (its own tripwire scans the whole directory) and the dev tool's
        // constant-speed pod.
        root.join("crates/ble/src/peripheral/server.rs"),
        root.join("crates/ble/src/peripheral/bluez.rs"),
        root.join("crates/devtool/src/foot_pod.rs"),
        root.join("crates")
            .join("app-android")
            .join("src")
            .join("foot_pod.rs"),
        root.join("android/app/src/main/kotlin/io/fennecpace/app/FootPodServer.kt"),
    ];
    // Split so that this file does not hold them either.
    let forbidden = [
        ["fe", "ed("].concat(),
        ["bel", "t."].concat(),
        ["Intent::S", "et"].concat(),
        ["Command::G", "att"].concat(),
        ["Trans", "port"].concat(),
    ];
    for path in &files {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("{} unreadable: {e}", path.display()));
        for word in &forbidden {
            assert!(!text.contains(word), "{} holds {word:?}", path.display());
        }
    }
}

/// A scripted workout with a link drop: what the treadmill is sent.
fn scenario(rig: &mut Rig, watch: &[PodState], hint: Option<PodHint>) {
    rig.connect();
    for state in watch {
        rig.input(Input::FootPod(state.clone()));
    }
    if hint.is_some() {
        rig.input(Input::FootPodHint(hint));
    }
    rig.start_belt();
    rig.ui(UiIntent::PasteApply(
        "0:30@8kmh + 0:30@12kmh + 0:30@10kmh".to_owned(),
    ));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(40));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    for state in watch {
        rig.input(Input::FootPod(state.clone()));
    }
    if hint.is_some() {
        rig.input(Input::FootPodHint(None));
        rig.input(Input::FootPodHint(hint));
    }
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(2));
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(80));
    assert_eq!(rig.view().run.mode, RunMode::None, "the workout ended");
}

#[test]
fn the_foot_pod_never_changes_what_the_treadmill_is_sent() {
    let mut off = rig(Settings::default(), "simulated-treadmill", false);
    scenario(&mut off, &[], None);

    let mut on = pod_rig();
    scenario(
        &mut on,
        &[PodState::Advertising, PodState::Subscribed],
        None,
    );
    assert!(!sent(&on.commands).is_empty(), "the pod sent");

    let mut hinted = pod_rig();
    scenario(
        &mut hinted,
        &[PodState::Advertising],
        Some(PodHint::PairedLinkIdle),
    );

    let mut failing = pod_rig();
    scenario(
        &mut failing,
        &[
            PodState::Failed("the server could not be opened".to_owned()),
            PodState::PermissionRefused,
            PodState::Unavailable("Bluetooth is off".to_owned()),
        ],
        None,
    );
    failing.ui(UiIntent::RetryFootPod);
    assert!(sent(&failing.commands).is_empty());

    assert!(!off.writes.is_empty());
    assert_eq!(off.writes, on.writes);
    assert_eq!(off.writes, failing.writes);
    assert_eq!(off.writes, hinted.writes);
}
