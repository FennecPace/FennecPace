//! "Check my treadmill": the read-only check, the report, and the control test, which must
//! reach the belt only as a run does.

use std::path::Path;
use std::time::Duration;

use fennecpace_ftms::codec::control_point::{Request, ResultCode, StopKind};
use fennecpace_scan::inspect::PACKET_LOG_LIMIT;
use fennecpace_scan::sim::Profile;
use fennecpace_sim::{BeltState, SimConfig, Support};

use super::{Rig, inspect_simulator, secs};
use crate::model::check::{ACCEPT_BUDGET, LISTEN, START_BUDGET};
use crate::model::settings::Settings;
use crate::model::types::SIMULATOR_KEY;
use crate::model::view::{CheckStage, CheckVerdict, RunMode, StepMark};
use crate::model::{Command, DeviceId, Input, SimOp, UiIntent};

const FLAGS: &str = "simulated-treadmill,machine-check";
const STOP: Request = Request::StopOrPause(StopKind::Stop);

fn rig_on(config: SimConfig) -> Rig {
    Rig::with(Settings::default(), Some(FLAGS), config)
}

fn rig() -> Rig {
    rig_on(SimConfig::full_control())
}

fn check_device() -> UiIntent {
    UiIntent::CheckDevice(SIMULATOR_KEY.to_owned())
}

/// A rig whose check of the simulator in this profile has finished.
fn checked(profile: Profile) -> Rig {
    let mut rig = rig();
    let index = Profile::ALL.iter().position(|p| *p == profile).unwrap();
    rig.ui(UiIntent::SetCheckProfile(i32::try_from(index).unwrap()));
    rig.ui(check_device());
    rig.finish_check();
    assert_eq!(rig.view().check.stage, CheckStage::Result);
    rig
}

/// A rig with a finished check whose control test waits for its confirmation.
fn at_confirmation(mut rig: Rig) -> Rig {
    rig.ui(UiIntent::StartControlTest);
    rig.advance(secs(1));
    assert_eq!(rig.view().check.stage, CheckStage::TestConfirm);
    rig
}

fn checked_on(config: SimConfig) -> Rig {
    let mut rig = rig_on(config);
    rig.ui(check_device());
    rig.finish_check();
    rig
}

/// Advances until the control test is over, at most `limit`.
fn run_test(rig: &mut Rig, limit: Duration) {
    let mut left = limit;
    while !rig.view().check.test_done {
        assert!(!left.is_zero(), "the test did not end within {limit:?}");
        let view = rig.view();
        assert_eq!(view.check.stage, CheckStage::Testing);
        assert_ne!(view.run.mode, RunMode::None, "a run carries the test");
        rig.advance(Duration::from_millis(100));
        left = left.saturating_sub(Duration::from_millis(100));
    }
}

fn speed_writes(writes: &[Request]) -> Vec<u16> {
    writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .collect()
}

fn incline_writes(writes: &[Request]) -> Vec<i16> {
    writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetInclination(incline) => Some(*incline),
            _ => None,
        })
        .collect()
}

fn report(rig: &mut Rig) -> serde_json::Value {
    let before = rig.exports.len();
    rig.ui(UiIntent::ExportCheck);
    assert_eq!(rig.exports.len(), before + 1, "one file per export");
    serde_json::from_str(&rig.exports.last().unwrap().1).expect("the report is JSON")
}

/// The verdict card after a control test, checked against the exported report: the report
/// names the same verdict and gives the card's text as its reason.
fn tested_verdict(rig: &mut Rig) -> (CheckVerdict, String, String) {
    let json = report(rig);
    let view = rig.view().check;
    assert_eq!(json["app"]["verdict_reason"], view.verdict_text.as_str());
    let name = json["app"]["verdict"].as_str().unwrap().to_owned();
    (view.verdict, view.verdict_title, name)
}

fn summary(rig: &Rig) -> Vec<(String, String)> {
    rig.view()
        .check
        .test_summary
        .into_iter()
        .map(|f| (f.key, f.value))
        .collect()
}

fn summary_of(speed: &str, incline: &str, stop: &str) -> Vec<(String, String)> {
    vec![
        ("Speed control".to_owned(), speed.to_owned()),
        ("Incline control".to_owned(), incline.to_owned()),
        ("Stop from the app".to_owned(), stop.to_owned()),
    ]
}

// --- the entry point and the read-only check -------------------------------------------------

#[test]
fn switched_off_there_is_no_entry_and_no_check() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetFeature("machine-check".to_owned(), true));
    assert!(rig.view().check.enabled, "switched on: the entry is there");
    rig.ui(UiIntent::SetFeature("machine-check".to_owned(), false));
    assert!(
        !rig.view().settings.machine_check,
        "the one switch, in Settings"
    );
    assert!(!rig.view().check.enabled);
    let from = rig.commands.len();
    rig.ui(check_device());
    rig.ui(UiIntent::StartControlTest);
    rig.ui(UiIntent::SetCheckProfile(2));
    assert!(!rig.view().check.open);
    let after = rig.commands.get(from..).unwrap_or(&[]);
    assert!(
        !after.iter().any(|c| !matches!(c, Command::SaveSettings(_))),
        "{after:?}"
    );
}

#[test]
fn only_a_treadmill_the_app_knows_can_be_checked() {
    let mut rig = rig();
    assert!(rig.view().check.enabled);
    rig.ui(UiIntent::CheckDevice("AA:BB".to_owned()));
    rig.ui(UiIntent::CheckDevice(String::new()));
    assert!(!rig.view().check.open);
    assert!(rig.commands.is_empty());
    // The simulator only while its own feature is on.
    let mut rig = Rig::with(
        Settings::default(),
        Some("machine-check"),
        SimConfig::full_control(),
    );
    rig.ui(check_device());
    assert!(!rig.view().check.open);
}

#[test]
fn the_check_shows_its_stages_and_the_listen_progress() {
    let mut rig = rig();
    rig.ui(check_device());
    let view = rig.view().check;
    assert!(view.open);
    assert_eq!(view.stage, CheckStage::Connecting);
    assert_eq!(view.device_name, "Simulated treadmill");
    assert_eq!(rig.commands, [Command::StartCheck(DeviceId::Simulator)]);

    rig.input(Input::CheckStage(fennecpace_scan::inspect::Stage::Reading));
    assert_eq!(rig.view().check.stage, CheckStage::Reading);
    rig.input(Input::CheckStage(
        fennecpace_scan::inspect::Stage::Listening,
    ));
    let view = rig.view().check;
    assert_eq!(view.stage, CheckStage::Listening);
    assert_eq!(
        (view.progress, view.seconds_left, view.listen_s),
        (0, 20, 20)
    );
    rig.tick_model(Duration::from_millis(5_100));
    let view = rig.view().check;
    assert_eq!((view.progress, view.seconds_left), (255, 15), "rounded up");
    // Past the end the bar is full; it never overflows.
    rig.tick_model(LISTEN);
    rig.tick_model(secs(86_400));
    let view = rig.view().check;
    assert_eq!((view.progress, view.seconds_left), (1000, 0));
}

#[test]
fn each_simulator_profile_gets_its_verdict_and_facts() {
    let full = checked(Profile::FullControl).view().check;
    // A read-only check knows only what the treadmill claims: never "Works".
    assert_eq!(full.verdict, CheckVerdict::ShouldWork);
    assert_eq!(full.verdict_title, "Should work with FennecPace");
    assert_eq!(
        full.verdict_text,
        "It says it takes speed and incline targets. This is what the treadmill says about \
         itself; the control test shows whether it does it."
    );
    assert!(full.can_test);
    let fact = |key: &str| {
        full.facts
            .iter()
            .find(|f| f.key == key)
            .map(|f| f.value.clone())
            .unwrap_or_else(|| panic!("no fact {key}: {:?}", full.facts))
    };
    assert_eq!(fact("Speed range"), "1.0 km/h to 20.0 km/h, step 0.1 km/h");
    assert_eq!(fact("Incline range"), "0 % to 15 %, step 0.5 %");
    assert_eq!(fact("Says it takes speed targets"), "Yes");
    assert_eq!(fact("Says it takes incline targets"), "Yes");
    assert_eq!(fact("Control point"), "Yes");
    assert!(
        fact("Live data").ends_with("packets in 20 s"),
        "{}",
        fact("Live data")
    );
    assert!(
        fact("Live values seen").contains("speed"),
        "{}",
        fact("Live values seen")
    );
    assert!(full.contents.contains("Bluetooth address"));

    // It claims speed targets and refuses them: only the control test can tell.
    let incline_only = checked(Profile::InclineOnly).view().check;
    assert_eq!(incline_only.verdict, CheckVerdict::ShouldWork);
    assert!(incline_only.verdict_text.contains("control test"));

    let data_only = checked(Profile::DataOnly).view().check;
    assert_eq!(data_only.verdict, CheckVerdict::DataOnly);
    assert_eq!(data_only.verdict_title, "Live data only, no control");
    assert!(!data_only.can_test, "no control point: nothing to test");
    assert!(
        data_only
            .facts
            .iter()
            .any(|f| f.key == "Control point" && f.value == "No")
    );
}

#[test]
fn no_control_test_without_a_control_point() {
    let mut rig = checked(Profile::DataOnly);
    let commands = rig.commands.len();
    rig.ui(UiIntent::StartControlTest);
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(2));
    assert_eq!(rig.view().check.stage, CheckStage::Result);
    assert_eq!(rig.commands.len(), commands, "nothing connected");
    assert!(rig.writes.is_empty());
}

#[test]
fn the_check_closes_the_apps_own_link_first() {
    let mut rig = rig();
    rig.connect();
    let from = rig.commands.len();
    rig.ui(check_device());
    assert_eq!(
        rig.commands[from..],
        [
            Command::Disconnect,
            Command::StartCheck(DeviceId::Simulator)
        ]
    );
    assert!(rig.moving_writes_since(0).is_empty(), "{:?}", rig.writes);
}

#[test]
fn no_check_during_a_run() {
    let mut rig = rig();
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    let from = rig.commands.len();
    rig.ui(check_device());
    assert!(!rig.view().check.open);
    assert_eq!(rig.commands.len(), from);
    assert_eq!(rig.view().run.mode, RunMode::Free);
}

#[test]
fn cancel_mid_listen_closes_the_check_and_a_late_result_is_dropped() {
    let mut rig = rig();
    rig.ui(check_device());
    rig.input(Input::CheckStage(
        fennecpace_scan::inspect::Stage::Listening,
    ));
    rig.tick_model(secs(7));
    // The driver would still deliver this result; take it before cancelling.
    let (late, _stages) = inspect_simulator(Profile::FullControl);
    rig.ui(UiIntent::CancelCheck);
    assert_eq!(rig.commands.last(), Some(&Command::CancelCheck));
    assert_eq!(rig.checking, None);
    let view = rig.view().check;
    assert!(!view.open);
    assert_eq!(view.stage, CheckStage::Closed);
    rig.input(Input::CheckDone(Box::new(late)));
    rig.input(Input::CheckStage(fennecpace_scan::inspect::Stage::Closing));
    assert!(!rig.view().check.open, "an outdated result opens nothing");
    // Cancel with nothing running does nothing.
    let from = rig.commands.len();
    rig.ui(UiIntent::CancelCheck);
    assert_eq!(rig.commands.len(), from);
}

#[test]
fn a_failed_connect_says_why_and_can_be_closed() {
    let mut rig = rig();
    rig.ui(check_device());
    rig.input(Input::CheckFailed("device not found".to_owned()));
    let view = rig.view().check;
    assert_eq!(view.stage, CheckStage::Failed);
    assert_eq!(view.failure, "device not found");
    assert!(!view.can_test);
    rig.ui(UiIntent::ExportCheck);
    assert!(rig.exports.is_empty(), "nothing to export");
    rig.ui(UiIntent::CloseCheck);
    assert!(!rig.view().check.open);
    // The same check can be run again.
    rig.ui(check_device());
    assert_eq!(rig.view().check.stage, CheckStage::Connecting);
}

#[test]
fn the_profile_changes_the_simulated_machine_everywhere() {
    let mut rig = rig();
    rig.connect();
    // Changing the machine drops the link to the old one.
    let from = rig.commands.len();
    rig.ui(UiIntent::SetCheckProfile(2));
    assert_eq!(
        rig.commands[from..],
        [Command::Disconnect, Command::SimProfile(Profile::DataOnly)]
    );
    assert_eq!(rig.view().check.sim_profile, 2);
    // One past the last profile, and a negative index: unchanged.
    rig.ui(UiIntent::SetCheckProfile(3));
    rig.ui(UiIntent::SetCheckProfile(-1));
    assert_eq!(rig.view().check.sim_profile, 2);
    assert_eq!(rig.profile, Profile::DataOnly);
}

// --- the report -------------------------------------------------------------------------------

#[test]
fn the_report_is_the_scanners_plus_the_app_section_without_the_address() {
    let mut rig = checked(Profile::FullControl);
    let json = report(&mut rig);
    let (name, text) = rig.exports.last().unwrap().clone();
    assert!(
        name.starts_with("fennecpace-check-") && name.ends_with(".json"),
        "{name}"
    );
    assert_eq!(name.len(), "fennecpace-check-YYYYMMDD-HHMMSS.json".len());
    assert!(text.ends_with('\n'));

    // The scanner's schema, with the app as the tool.
    assert_eq!(json["report_version"], 1);
    assert_eq!(json["tool"]["name"], "fennecpace");
    assert_eq!(json["tool"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(json["os"]["family"], std::env::consts::OS);
    assert_eq!(json["mode"], "read_only");
    assert_eq!(json["control"], serde_json::Value::Null);
    assert_eq!(json["simulator_profile"], "full-control");
    assert!(json["notifications"].as_array().unwrap().len() >= 19);
    assert!(
        json["gatt"]["services"]
            .as_array()
            .is_some_and(|s| !s.is_empty())
    );

    // Privacy: the address is gone, the advertised name stays.
    assert!(!text.contains("00:00:00:00:00:00"));
    assert_eq!(json["selected_device"]["address"], "redacted");
    assert_eq!(json["selected_device"]["id"], "redacted");
    assert_eq!(
        json["selected_device"]["name"],
        "Simulated treadmill (full-control)"
    );

    let app = &json["app"];
    assert_eq!(app["verdict"], "should_work");
    assert_eq!(
        app["verdict_reason"],
        "It says it takes speed and incline targets."
    );
    assert_eq!(app["packet_limit"], PACKET_LOG_LIMIT);
    assert_eq!(app["packets_dropped"], 0);
    assert_eq!(app["control_test"], serde_json::Value::Null);
    assert!(
        app["redacted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "bluetooth_address")
    );

    let view = rig.view().check;
    assert!(view.export_ok);
    assert_eq!(view.export_message, format!("Saved as /somewhere/{name}"));
}

#[test]
fn a_failed_export_is_shown_and_can_be_tried_again() {
    let mut rig = checked(Profile::DataOnly);
    rig.export_error = Some("disk full".to_owned());
    rig.ui(UiIntent::ExportCheck);
    let view = rig.view().check;
    assert!(!view.export_ok);
    assert_eq!(
        view.export_message,
        "The report could not be written: disk full"
    );
    rig.export_error = None;
    rig.ui(UiIntent::ExportCheck);
    assert!(rig.view().check.export_ok);
    assert_eq!(rig.exports.len(), 2);
}

// --- the control test ---------------------------------------------------------------------------

#[test]
fn nothing_moves_before_the_confirmation_and_declining_leaves_the_belt_alone() {
    let mut rig = checked(Profile::FullControl);
    rig.ui(UiIntent::StartControlTest);
    assert!(
        rig.commands
            .contains(&Command::Connect(DeviceId::Simulator))
    );
    rig.advance(secs(1));
    let view = rig.view().check;
    assert_eq!(view.stage, CheckStage::TestConfirm);
    assert_eq!(
        view.test_plan,
        [
            "The belt starts.",
            "Speed goes to 1.0 km/h, up to 1.5 km/h and back.",
            "Incline moves by 1 % and back.",
            "The belt stops."
        ]
    );
    // The question can stay open for any time: nothing is sent.
    rig.advance(secs(120));
    assert_eq!(rig.view().check.stage, CheckStage::TestConfirm);
    assert!(rig.moving_writes_since(0).is_empty(), "{:?}", rig.writes);
    assert_eq!(rig.view().run.mode, RunMode::None);

    rig.ui(UiIntent::CancelControlTest);
    assert_eq!(rig.commands.last(), Some(&Command::Disconnect));
    rig.advance(secs(5));
    let view = rig.view();
    assert_eq!(view.check.stage, CheckStage::Result);
    assert!(!view.check.test_done);
    assert!(rig.moving_writes_since(0).is_empty());
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
}

#[test]
fn confirmation_without_a_question_does_nothing() {
    let mut rig = checked(Profile::FullControl);
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(2));
    assert_eq!(rig.view().check.stage, CheckStage::Result);
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert!(rig.writes.is_empty());
    // Nor does it start a test in an ordinary run.
    let mut rig = rig_on(SimConfig::full_control());
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(2));
    assert!(rig.moving_writes_since(0).is_empty());
}

#[test]
fn the_control_test_runs_its_sequence_through_the_belt_controller() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    let from = rig.write_count();
    rig.ui(UiIntent::ConfirmControlTest);
    assert_eq!(rig.view().run.mode, RunMode::Free, "an ordinary free run");
    run_test(&mut rig, secs(120));

    let writes = rig.writes_since(from).to_vec();
    assert_eq!(
        writes
            .iter()
            .filter(|r| **r == Request::StartOrResume)
            .count(),
        1
    );
    // Lowest speed, up half a km/h and back; every value on the machine's grid.
    let speeds = speed_writes(&writes);
    assert_eq!(speeds.first(), Some(&100));
    assert_eq!(speeds.iter().max(), Some(&150));
    assert_eq!(speeds.last(), Some(&100));
    assert_eq!(incline_writes(&writes), [10, 0]);
    assert_eq!(writes.last(), Some(&STOP), "{writes:?}");
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);

    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None, "the run is over");
    assert_eq!(view.check.stage, CheckStage::Result);
    assert_eq!(summary(&rig), summary_of("Worked", "Worked", "Worked"));
    assert_eq!(view.check.test_message, "The test ran to its end.");
    assert_eq!(view.check.test_rows.len(), 7);
    assert!(view.check.test_rows.iter().all(|r| r.mark == StepMark::Ok));
    assert!(
        rig.app.history().runs().is_empty(),
        "a test is not a run of the user's"
    );

    // Only now the card says "Works", and it states what was tested, not what is claimed.
    assert_eq!(
        tested_verdict(&mut rig),
        (
            CheckVerdict::Works,
            "Works with FennecPace".to_owned(),
            "works".to_owned()
        )
    );
    assert_eq!(
        rig.view().check.verdict_text,
        "Tested: speed control worked, incline control worked, stop from the app worked."
    );

    let json = report(&mut rig);
    let test = &json["app"]["control_test"];
    assert_eq!(test["ended_by"], "completed");
    assert_eq!(test["speed_control"], "worked");
    assert_eq!(test["incline_control"], "worked");
    assert_eq!(test["stop"], "worked");
    let steps = test["steps"].as_array().unwrap();
    let actions: Vec<&str> = steps
        .iter()
        .map(|s| s["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        [
            "start",
            "speed_minimum",
            "speed_up",
            "speed_back",
            "incline_up",
            "incline_back",
            "stop"
        ]
    );
    let up = &steps[2];
    assert_eq!(up["asked_raw"], 150);
    assert_eq!(up["sent_raw"], 150);
    assert_eq!(up["unit"], "0.01 km/h");
    assert_eq!(up["response"], "accepted");
    assert_eq!(up["reached"], true);
    assert!((up["measured_raw"].as_i64().unwrap() - 150).abs() <= 20);
    assert_eq!(steps[4]["asked_raw"], 10);
    assert_eq!(steps[4]["unit"], "0.1 %");
    // The packets of the test: relative time, characteristic, bytes.
    let packets = test["packets"].as_array().unwrap();
    assert!(!packets.is_empty());
    assert!(packets.len() <= PACKET_LOG_LIMIT);
    assert!(packets.iter().all(|p| p["phase"] == "control"));
    assert!(
        packets
            .iter()
            .any(|p| p["name"] == "fitness_machine_control_point"),
        "{:?}",
        packets[0]
    );
    assert_eq!(test["packet_limit"], PACKET_LOG_LIMIT);
    assert_eq!(test["packets_dropped"], 0);
}

#[test]
fn the_users_caps_bound_the_test() {
    let settings = Settings {
        cap_speed: 120,
        cap_incline: 5,
        ..Settings::default()
    };
    let mut rig = Rig::with(settings.sanitized(), Some(FLAGS), SimConfig::full_control());
    let cap_speed = rig.app.settings().cap_speed;
    let cap_incline = rig.app.settings().cap_incline;
    rig.ui(check_device());
    rig.finish_check();
    let mut rig = at_confirmation(rig);
    rig.ui(UiIntent::ConfirmControlTest);
    run_test(&mut rig, secs(120));
    let speeds = speed_writes(&rig.writes);
    assert!(!speeds.is_empty());
    assert!(
        speeds.iter().all(|s| *s <= cap_speed),
        "{speeds:?} above {cap_speed}"
    );
    assert!(
        incline_writes(&rig.writes)
            .iter()
            .all(|i| *i <= cap_incline),
        "{:?} above {cap_incline}",
        rig.writes
    );
}

#[test]
fn a_machine_without_speed_targets_is_tested_on_incline_only() {
    let mut rig = at_confirmation(checked_on(SimConfig {
        speed_target: Support::Refused(ResultCode::OperationFailed),
        ..SimConfig::full_control()
    }));
    assert_eq!(
        rig.view().check.test_plan,
        [
            "The belt starts.",
            "Speed is not changed: this treadmill takes no speed targets.",
            "Incline moves by 1 % and back.",
            "The belt stops."
        ]
    );
    rig.ui(UiIntent::ConfirmControlTest);
    run_test(&mut rig, secs(60));
    assert!(speed_writes(&rig.writes).is_empty());
    assert_eq!(incline_writes(&rig.writes), [10, 0]);
    assert_eq!(
        summary(&rig),
        summary_of("Not supported", "Worked", "Worked")
    );
}

#[test]
fn a_rejected_command_ends_the_test_with_a_stop() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    while rig.view().check.test_rows[1].mark != StepMark::Ok {
        rig.advance(Duration::from_millis(100));
        assert!(rig.now < secs(600));
    }
    // From here the machine answers "Operation Failed" to every speed target.
    rig.fail_speed_answers = true;
    let from = rig.write_count();
    run_test(&mut rig, secs(60));
    let after = rig.writes_since(from).to_vec();
    assert_eq!(
        speed_writes(&after).len(),
        1,
        "one refused write, no retry: {after:?}"
    );
    assert!(
        incline_writes(&after).is_empty(),
        "no step after the failed one"
    );
    assert_eq!(after.last(), Some(&STOP));
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(
        summary(&rig),
        summary_of("Did not work", "Not tested", "Worked")
    );
    let view = rig.view().check;
    assert_eq!(view.test_message, "A step failed.");
    assert_eq!(view.test_rows[2].mark, StepMark::Failed);
    // Nothing was shown to work: the claim no longer carries the card.
    assert_eq!(
        tested_verdict(&mut rig),
        (
            CheckVerdict::ControlFailed,
            "Control did not work, live data only".to_owned(),
            "control_failed".to_owned()
        )
    );
    assert_eq!(
        rig.view().check.verdict_text,
        "A step failed. Tested: speed control did not work, incline control was not tested, \
         stop from the app worked."
    );
    let json = report(&mut rig);
    let test = &json["app"]["control_test"];
    assert_eq!(test["ended_by"], "step_failed");
    let steps = test["steps"].as_array().unwrap();
    assert_eq!(steps[2]["action"], "speed_up");
    assert_eq!(steps[2]["asked_raw"], 150);
    assert_eq!(steps[2]["response"], "operation_failed");
    assert_eq!(steps[2]["reached"], serde_json::Value::Null);
    assert_eq!(steps.last().unwrap()["action"], "stop");
    assert_eq!(steps.last().unwrap()["response"], "accepted");
    assert_eq!(steps.len(), 4, "start, lowest speed, the failed step, stop");
}

#[test]
fn control_taken_away_ends_the_test() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    while rig.view().check.test_rows[0].mark != StepMark::Ok {
        rig.advance(Duration::from_millis(100));
        assert!(rig.now < secs(600));
    }
    // The console takes control: the machine would refuse whatever comes next.
    rig.device.sim.console_take_control();
    let from = rig.write_count();
    rig.advance(secs(3));
    let view = rig.view().check;
    assert_eq!(
        view.stage,
        CheckStage::Testing,
        "the belt still moves: Stop stays"
    );
    assert!(view.test_stopping);
    // Without control the machine takes no Stop from the app either: the user is told.
    assert!(
        view.test_message.contains("Press Stop on the console"),
        "{}",
        view.test_message
    );
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    run_test(&mut rig, secs(60));
    assert!(
        rig.moving_writes_since(from).is_empty(),
        "{:?}",
        rig.writes_since(from)
    );
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(
        summary(&rig),
        summary_of("Did not work", "Not tested", "Not tested")
    );
    let json = report(&mut rig);
    let test = &json["app"]["control_test"];
    assert_eq!(test["ended_by"], "control_lost");
    assert_eq!(test["steps"][1]["response"], "control_lost");
}

#[test]
fn a_device_that_does_not_connect_gets_no_test() {
    let mut rig = checked(Profile::FullControl);
    rig.device.link_blocked = true;
    rig.ui(UiIntent::StartControlTest);
    rig.advance(secs(1));
    let view = rig.view().check;
    assert_eq!(view.stage, CheckStage::Result);
    assert!(view.test_done);
    assert_eq!(
        view.test_message,
        "The treadmill could not be connected for the test."
    );
    assert!(view.test_rows.is_empty());
    assert_eq!(
        summary(&rig),
        summary_of("Not tested", "Not tested", "Not tested")
    );
    assert!(rig.writes.is_empty());
    let json = report(&mut rig);
    assert_eq!(json["app"]["control_test"]["ended_by"], "could_not_connect");
}

#[test]
fn a_machine_that_refuses_start_and_stop_is_told_apart() {
    // No speed targets, and no Start or Stop for the app.
    let mut rig = at_confirmation(checked(Profile::InclineOnly));
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(2));
    let view = rig.view().check;
    assert_eq!(view.stage, CheckStage::Testing);
    assert!(
        view.test_message.contains("Press Start on the console"),
        "{}",
        view.test_message
    );
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    // The user starts it on the console; the incline steps follow, then the Stop it refuses.
    rig.ui(UiIntent::Sim(SimOp::StartBelt));
    while !rig.view().check.test_stopping {
        rig.advance(Duration::from_millis(100));
        assert!(rig.now < secs(600));
    }
    rig.advance(secs(6));
    let view = rig.view().check;
    assert_eq!(
        view.stage,
        CheckStage::Testing,
        "the belt still moves: Stop stays"
    );
    assert!(
        view.test_message.contains("Press Stop on the console"),
        "{}",
        view.test_message
    );
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    run_test(&mut rig, secs(30));
    assert!(speed_writes(&rig.writes).is_empty());
    assert_eq!(
        summary(&rig),
        summary_of("Not supported", "Worked", "Console only")
    );
    // Console-only Stop is a machine the app can drive: a pass, with the Stop named.
    assert_eq!(tested_verdict(&mut rig).0, CheckVerdict::Works);
    assert!(
        rig.view()
            .check
            .verdict_text
            .contains("stop is on the console only")
    );
    let json = report(&mut rig);
    let steps = json["app"]["control_test"]["steps"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(steps[0]["action"], "start");
    assert_eq!(steps[0]["response"], "op_code_not_supported");
    assert_eq!(steps.last().unwrap()["action"], "stop");
    assert_eq!(steps.last().unwrap()["response"], "op_code_not_supported");
}

#[test]
fn the_belt_not_starting_ends_the_test_after_the_start_budget() {
    let mut rig = at_confirmation(checked(Profile::InclineOnly));
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(START_BUDGET.saturating_sub(secs(1)));
    assert_eq!(rig.view().check.stage, CheckStage::Testing);
    run_test(&mut rig, secs(10));
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    let json = report(&mut rig);
    assert_eq!(json["app"]["control_test"]["ended_by"], "timeout");
    assert_eq!(json["app"]["control_test"]["incline_control"], "not_tested");
    assert_eq!(
        json["app"]["control_test"]["steps"][0]["response"],
        "op_code_not_supported"
    );
}

#[test]
fn an_unanswered_command_ends_the_test_with_a_stop() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    // Wait for the belt, then lose every answer of the machine.
    while !rig
        .view()
        .check
        .test_rows
        .iter()
        .any(|r| r.title == "Speed up a little" && r.mark == StepMark::Current)
    {
        rig.advance(Duration::from_millis(100));
        assert!(rig.now < secs(600));
    }
    rig.mute_indications = true;
    let from = rig.write_count();
    run_test(&mut rig, ACCEPT_BUDGET + secs(120));
    assert!(rig.stopped_by_app(from), "{:?}", rig.writes_since(from));
    let after_stop = rig
        .writes_since(from)
        .iter()
        .skip_while(|r| **r != STOP)
        .filter(|r| matches!(r, Request::SetTargetSpeed(_) | Request::StartOrResume))
        .count();
    assert_eq!(after_stop, 0, "nothing speeds the belt up after the Stop");
    let json = report(&mut rig);
    let test = &json["app"]["control_test"];
    assert_eq!(test["ended_by"], "timeout");
    assert_eq!(test["speed_control"], "failed");
    assert_eq!(tested_verdict(&mut rig).0, CheckVerdict::ControlFailed);
    let steps = test["steps"].as_array().unwrap();
    assert!(
        steps
            .iter()
            .any(|s| s["action"] == "speed_up" && s["response"] == "timeout"),
        "{steps:?}"
    );
}

#[test]
fn stop_from_the_user_ends_the_test_at_any_step() {
    for wait in [0_u64, 1, 4, 9, 15] {
        let mut rig = at_confirmation(checked(Profile::FullControl));
        rig.ui(UiIntent::ConfirmControlTest);
        rig.advance(secs(wait));
        if rig.view().check.test_done {
            continue;
        }
        let from = rig.write_count();
        rig.ui(UiIntent::Stop);
        let view = rig.view().check;
        assert!(view.test_stopping || view.test_done, "after {wait} s");
        run_test(&mut rig, secs(60));
        let after = rig.writes_since(from);
        assert!(
            !after
                .iter()
                .any(|r| matches!(r, Request::StartOrResume | Request::SetTargetInclination(_))),
            "after {wait} s: {after:?}"
        );
        // The stop ramps down; it never speeds up.
        let speeds = speed_writes(after);
        assert!(
            speeds.windows(2).all(|w| w[1] <= w[0]),
            "after {wait} s: {speeds:?}"
        );
        assert_eq!(
            rig.device.sim.state().belt,
            BeltState::Stopped,
            "after {wait} s"
        );
        let json = report(&mut rig);
        assert_eq!(
            json["app"]["control_test"]["ended_by"], "user_stop",
            "after {wait} s"
        );
        assert_eq!(rig.view().check.test_message, "You stopped the test.");
        // An aborted test proves nothing: the card stays at the claim and says so.
        let (verdict, title, name) = tested_verdict(&mut rig);
        assert_eq!(verdict, CheckVerdict::ShouldWork, "after {wait} s");
        assert_eq!(title, "Should work with FennecPace");
        assert_eq!(name, "should_work");
        let text = rig.view().check.verdict_text;
        assert!(
            text.contains("The control test did not show whether it does: You stopped the test."),
            "after {wait} s: {text}"
        );
        assert!(rig.view().check.can_test, "the test can be run again");
        assert!(rig.app.history().runs().is_empty());
    }
}

#[test]
fn the_run_screens_own_controls_do_nothing_during_the_test() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(4));
    assert_eq!(rig.view().check.stage, CheckStage::Testing);
    rig.ui(UiIntent::RequestSpeed(1800));
    rig.ui(UiIntent::RequestSpeedDelta(500));
    rig.ui(UiIntent::RequestIncline(100));
    rig.ui(UiIntent::Pause);
    rig.ui(UiIntent::CloseCheck);
    assert_eq!(
        rig.view().check.stage,
        CheckStage::Testing,
        "the screen stays"
    );
    run_test(&mut rig, secs(120));
    assert!(
        speed_writes(&rig.writes).iter().all(|s| *s <= 150),
        "{:?}",
        rig.writes
    );
    assert_eq!(incline_writes(&rig.writes), [10, 0]);
    assert_eq!(summary(&rig), summary_of("Worked", "Worked", "Worked"));
}

#[test]
fn a_lost_link_ends_the_test_and_the_stop_is_sent_when_it_is_back() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(4));
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
    let from = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    let view = rig.view().check;
    assert_eq!(view.stage, CheckStage::Testing, "Stop stays on screen");
    assert!(view.test_link_lost);
    assert!(
        view.test_message.contains("link dropped"),
        "{}",
        view.test_message
    );
    assert!(rig.writes_since(from).is_empty());

    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    run_test(&mut rig, secs(60));
    let after = rig.writes_since(from);
    assert!(after.contains(&STOP), "{after:?}");
    assert!(
        !after
            .iter()
            .any(|r| matches!(r, Request::StartOrResume | Request::SetTargetInclination(_))),
        "{after:?}"
    );
    let speeds = speed_writes(after);
    assert!(speeds.windows(2).all(|w| w[1] <= w[0]), "{speeds:?}");
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    let json = report(&mut rig);
    assert_eq!(json["app"]["control_test"]["ended_by"], "link_lost");
}

#[test]
fn a_lost_link_that_stays_lost_can_be_ended_by_hand() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(4));
    let from = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(2));
    rig.ui(UiIntent::EndRunAndSave);
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert!(view.check.test_done);
    assert_eq!(view.check.test_message, "The link dropped during the test.");
    assert!(rig.writes_since(from).is_empty(), "nothing could be sent");
    assert!(rig.app.history().runs().is_empty());
    let json = report(&mut rig);
    let test = &json["app"]["control_test"];
    assert_eq!(test["ended_by"], "link_lost");
    assert_eq!(test["stop"], "failed");
}

#[test]
fn closing_the_window_during_the_test_goes_through_the_close_sheet() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(4));
    rig.ui(UiIntent::CloseRequested);
    let view = rig.view();
    assert!(!view.quit, "the window stays");
    assert!(view.notices.close.visible);
    let from = rig.write_count();
    rig.ui(UiIntent::ConfirmClose);
    let mut left = 600;
    while !rig.view().quit {
        rig.advance(Duration::from_millis(100));
        left -= 1;
        assert!(left > 0, "the window did not close");
    }
    assert!(rig.stopped_by_app(from));
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert!(rig.app.history().runs().is_empty());
}

#[test]
fn the_packet_log_of_the_test_is_bounded() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(1));
    // A machine that floods: far more packets than the log keeps. Training Status is a
    // characteristic the belt controller does not read.
    let flood = PACKET_LOG_LIMIT + 250;
    for _ in 0..flood {
        rig.app.handle(Input::Notification {
            characteristic: fennecpace_ftms::uuid::expand(0x2ad3),
            value: vec![0x00, 0x01],
        });
    }
    run_test(&mut rig, secs(120));
    let json = report(&mut rig);
    let test = &json["app"]["control_test"];
    let packets = test["packets"].as_array().unwrap();
    assert_eq!(packets.len(), PACKET_LOG_LIMIT, "exactly the bound");
    assert!(test["packets_dropped"].as_u64().unwrap() >= 250);
    assert_eq!(test["packet_limit"], PACKET_LOG_LIMIT);
    assert_eq!(packets[5]["raw_hex"], "0001");
    assert_eq!(summary(&rig), summary_of("Worked", "Worked", "Worked"));
}

#[test]
fn the_test_can_be_run_again_and_the_check_left() {
    let mut rig = at_confirmation(checked(Profile::FullControl));
    rig.ui(UiIntent::ConfirmControlTest);
    run_test(&mut rig, secs(120));
    let mut rig = at_confirmation(rig);
    assert!(!rig.view().check.test_done, "the old record is gone");
    rig.ui(UiIntent::ConfirmControlTest);
    run_test(&mut rig, secs(120));
    assert_eq!(summary(&rig), summary_of("Worked", "Worked", "Worked"));
    rig.ui(UiIntent::CloseCheck);
    let view = rig.view();
    assert!(!view.check.open);
    assert_eq!(view.check.stage, CheckStage::Closed);
    rig.ui(UiIntent::ExportCheck);
    assert_eq!(rig.exports.len(), 0);
}

// --- tripwires --------------------------------------------------------------------------------

fn source(relative: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative))
        .unwrap_or_else(|e| panic!("{relative}: {e}"))
}

/// The script of the control test has no handle on the belt: it names neither the belt
/// controller nor its intents, and the model grants its wishes in one place.
#[test]
fn the_script_cannot_reach_the_belt_controller() {
    let script = source("src/model/check.rs");
    for word in [
        ["Belt", "Controller"].concat(),
        ["Intent", "::"].concat(),
        ["intent_", "to_belt"].concat(),
        ["Command", "::"].concat(),
        ["control", "::", "belt"].concat(),
        ["Act", "ion::"].concat(),
        ["Effect", "::"].concat(),
    ] {
        assert!(!script.contains(&word), "check.rs names {word}");
    }
    let model = source("src/model/mod.rs");
    let grants = ["Wish::Belt(ask) => self.", "ask_belt(ask)"].concat();
    assert_eq!(model.matches(&grants).count(), 1);
    assert_eq!(model.matches(&["fn ", "ask_belt("].concat()).count(), 1);
    assert_eq!(
        model.matches(&["self.", "ask_belt("].concat()).count(),
        1,
        "one caller"
    );
}

/// The app runs the scanner read-only: no app source names the scanner's own control test or
/// the consent that unlocks it, and the scanner is built without the feature that can make one.
#[test]
fn the_app_never_runs_the_scanners_control_test() {
    fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("src readable") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n == "tests") {
                    continue;
                }
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("readable");
                out.push((path.display().to_string(), text));
            }
        }
    }
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 5);
    let banned = [
        ["Control", "Consent"].concat(),
        ["ask_", "consent"].concat(),
        ["inspect::", "inspect("].concat(),
        ["fennecpace_scan::", "control"].concat(),
        ["scan::", "control::"].concat(),
    ];
    for (path, text) in &files {
        for word in &banned {
            assert!(!text.contains(word), "{path} names {word}");
        }
    }
    let workspace = source("../../Cargo.toml");
    let dependency = workspace
        .lines()
        .find(|l| l.starts_with("fennecpace-scan"))
        .expect("the workspace dependency");
    assert!(
        dependency.contains("default-features = false"),
        "{dependency}"
    );
    let manifest = source("Cargo.toml");
    let line = manifest
        .lines()
        .find(|l| l.starts_with("fennecpace-scan"))
        .expect("the app's dependency");
    assert!(!line.contains("features"), "{line}");
}

#[test]
fn the_report_is_saved_where_the_dialog_says_and_a_cancel_says_nothing() {
    use crate::export::FileKind;
    let mut rig = checked(Profile::DataOnly);
    rig.export_later = true;
    // Saved where the user chose.
    rig.ui(UiIntent::ExportCheck);
    rig.input(Input::Exported(Ok(
        "Saved as /chosen/report.json".to_owned()
    )));
    let view = rig.view().check;
    assert!(view.export_ok && !view.exporting);
    assert_eq!(view.export_message, "Saved as /chosen/report.json");
    // Cancelled: nothing shown, the button works again.
    rig.ui(UiIntent::ExportCheck);
    assert!(rig.view().check.exporting);
    rig.input(Input::ExportCancelled(FileKind::CheckReport));
    let view = rig.view().check;
    assert!(!view.exporting && view.export_message.is_empty());
    // No dialog: the usual folder, said as before.
    rig.ui(UiIntent::ExportCheck);
    rig.input(Input::Exported(Ok(
        "Saved as /home/me/Documents/r.json".to_owned()
    )));
    assert_eq!(
        rig.view().check.export_message,
        "Saved as /home/me/Documents/r.json"
    );
}
