//! Limits: zero and huge time spans, intents in impossible orders, values out of range.

use std::time::Duration;

use fennecpace_core::session::UnixMillis;
use fennecpace_sim::SimConfig;

use super::Rig;
use crate::model::view::RunMode;
use crate::model::{Command, Input, UiIntent};

#[test]
fn zero_tick_changes_nothing() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    let before = rig.view();
    rig.input(Input::Tick {
        elapsed: Duration::ZERO,
        now: UnixMillis(0),
    });
    assert_eq!(rig.view().run, before.run);
}

#[test]
fn huge_tick_saturates_without_panic() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.input(Input::Tick {
        elapsed: Duration::MAX,
        now: UnixMillis(u64::MAX),
    });
    rig.input(Input::Tick {
        elapsed: Duration::MAX,
        now: UnixMillis(u64::MAX),
    });
    let view = rig.view();
    assert_eq!(view.run.telemetry.elapsed_s, i32::MAX, "saturated");
    assert_eq!(view.run.mode, RunMode::Free);
}

#[test]
fn stop_before_connect_is_ignored() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::Stop);
    rig.ui(UiIntent::Pause);
    rig.ui(UiIntent::Resume);
    rig.ui(UiIntent::RequestSpeed(1000));
    assert!(!rig.commands.iter().any(|c| matches!(c, Command::Gatt(_))));
    assert_eq!(rig.view().run.mode, RunMode::None);
}

#[test]
fn skip_with_no_workout_is_ignored() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    let before = rig.view();
    let commands = rig.commands.len();
    rig.ui(UiIntent::SkipStep);
    rig.ui(UiIntent::ExtendStep(30));
    rig.ui(UiIntent::AddRep);
    rig.ui(UiIntent::BackToPlan);
    assert_eq!(rig.commands.len(), commands);
    assert_eq!(rig.view(), before);
}

#[test]
fn confirm_with_nothing_pending_is_ignored() {
    let mut rig = Rig::connected();
    let commands = rig.commands.len();
    rig.ui(UiIntent::SendAndResume);
    rig.ui(UiIntent::KeepBeltAsIs);
    rig.ui(UiIntent::ConfirmStart);
    rig.ui(UiIntent::CancelStart);
    rig.ui(UiIntent::EndRunAndSave);
    rig.ui(UiIntent::Lap);
    assert_eq!(rig.commands.len(), commands);
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert!(rig.view().history.runs.is_empty());
}

#[test]
fn out_of_range_requests_are_clamped_not_trusted() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(i32::MAX));
    rig.ui(UiIntent::RequestInclineDelta(i32::MIN));
    rig.advance(Duration::from_secs(40));
    assert_eq!(rig.sim_target(), 1200, "held at the cap");
    assert_eq!(
        rig.device.sim.state().target_incline,
        0,
        "held at the minimum"
    );
    rig.ui(UiIntent::RequestSpeed(-5));
    rig.ui(UiIntent::SelectWorkout(-1));
    rig.ui(UiIntent::SelectRun(i32::MAX));
    rig.ui(UiIntent::SetTodayOffset(i32::MIN));
}

#[test]
fn connect_during_a_run_and_unknown_devices_are_ignored() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    let commands = rig.commands.len();
    rig.ui(UiIntent::Connect("unknown".to_owned()));
    rig.ui(UiIntent::ConnectSimulator);
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    assert_eq!(rig.commands.len(), commands);
}

#[test]
fn bluetooth_unavailable_is_a_visible_state() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::StartScan);
    let view = rig.view().connection;
    // Only the simulated heart-rate sensor is listed: nothing came from a scan.
    assert!(
        view.devices
            .iter()
            .all(|d| d.id == crate::model::sensor::SIM_SENSOR_KEY),
        "{:?}",
        view.devices
    );
    assert!(
        view.scan_message.contains("Bluetooth is off"),
        "{}",
        view.scan_message
    );
}
