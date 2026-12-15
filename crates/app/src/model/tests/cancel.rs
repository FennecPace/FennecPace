//! Cancel on a device card that is connecting: a treadmill, a heart-rate sensor, a saved device,
//! the simulated ones; a link that is made after the cancel; a reconnect in its backoff outside
//! a run. During a run the treadmill's reconnect cannot be cancelled (Stop and the reconnect
//! gate are untouched, nothing is written to the belt); a sensor's can.

use fennecpace_core::session::UnixMillis;
use fennecpace_sim::SimConfig;

use super::{Rig, running_free, secs};
use crate::model::saved::{Learned, SavedDevice, SavedDevices};
use crate::model::sensor::SIM_SENSOR_KEY;
use crate::model::settings::Settings;
use crate::model::types::SIMULATOR_KEY;
use crate::model::view::{Device, DeviceStatus, LinkState, RunMode};
use crate::model::{App, Command, FoundKind, Input, SimOp, UiIntent};

fn saved(id: &str, kind: FoundKind, name: &str) -> SavedDevice {
    SavedDevice {
        id: id.to_owned(),
        kind,
        name: name.to_owned(),
        last_used: UnixMillis(1_796_774_400_000),
        learned: Learned::default(),
    }
}

/// Bluetooth, a saved treadmill "tm" and a saved sensor "hr", and connects that hang.
fn stalled() -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(
        super::agreed(Settings::default()),
        Some("simulated-treadmill"),
    )
    .with_saved_devices(SavedDevices::from_list(vec![
        saved("tm", FoundKind::Treadmill, "Home treadmill"),
        saved("hr", FoundKind::HeartRateSensor, "Chest strap"),
    ]));
    rig.bluetooth = true;
    rig.stall_connects = true;
    rig
}

fn card(rig: &Rig, id: &str) -> Device {
    rig.view()
        .connection
        .devices
        .into_iter()
        .find(|d| d.id == id)
        .unwrap_or_else(|| panic!("{id} is listed"))
}

fn commands_since(rig: &Rig, from: usize) -> &[Command] {
    rig.commands.get(from..).unwrap_or(&[])
}

/// The commands since `from` that touch a link (settings saves left out).
fn link_commands_since(rig: &Rig, from: usize) -> Vec<Command> {
    commands_since(rig, from)
        .iter()
        .filter(|c| !matches!(c, Command::SaveSettings(_)))
        .cloned()
        .collect()
}

fn connects_since(rig: &Rig, from: usize) -> usize {
    commands_since(rig, from)
        .iter()
        .filter(|c| matches!(c, Command::Connect(_) | Command::ConnectSensor(_)))
        .count()
}

fn no_toasts(rig: &Rig) {
    let toasts = rig.view().notices.toasts;
    assert!(toasts.is_empty(), "no toast: {toasts:?}");
}

#[test]
fn cancel_during_a_treadmill_connect_returns_the_card_to_idle() {
    let mut rig = stalled();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(2));
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Connecting);
    assert_eq!(rig.view().connection.link, LinkState::Connecting);

    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    assert_eq!(commands_since(&rig, from), &[Command::Disconnect]);
    let tm = card(&rig, "tm");
    assert_eq!(tm.status, DeviceStatus::Available, "idle, not failed");
    assert!(tm.saved, "a saved device stays saved");
    assert_eq!(rig.view().connection.link, LinkState::Disconnected);
    rig.advance(secs(30));
    assert_eq!(connects_since(&rig, from), 0, "no retry after a cancel");
    no_toasts(&rig);
    assert_eq!(rig.app.saved_devices().len(), 2);
    assert!(
        rig.stored_devices.is_empty(),
        "the saved list is not rewritten"
    );
    assert!(rig.writes.is_empty());
}

#[test]
fn a_treadmill_link_made_after_the_cancel_is_closed_again() {
    let mut rig = stalled();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    let from = rig.commands.len();
    // The platform finishes the connect anyway (in the driver an outdated generation, which
    // it closes itself; here the model sees it).
    rig.input(Input::LinkUp);
    assert_eq!(commands_since(&rig, from), &[Command::Disconnect]);
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Available);
    assert_eq!(rig.view().connection.link, LinkState::Disconnected);
    // A failure that arrives late is not shown either.
    rig.input(Input::ConnectFailed("timed out".to_owned()));
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Available);
    no_toasts(&rig);
    assert!(rig.writes.is_empty());
}

#[test]
fn cancel_during_a_sensor_connect_returns_the_card_to_idle() {
    let mut rig = stalled();
    rig.ui(UiIntent::Connect("hr".to_owned()));
    assert_eq!(card(&rig, "hr").status, DeviceStatus::Connecting);

    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect("hr".to_owned()));
    assert_eq!(link_commands_since(&rig, from), [Command::DisconnectSensor]);
    let hr = card(&rig, "hr");
    assert_eq!(hr.status, DeviceStatus::Available);
    assert!(hr.saved);
    assert_eq!(
        rig.app.settings().hr_sensor,
        None,
        "no longer the stored sensor"
    );

    // A link made after the cancel is closed again, and a late failure stays quiet.
    let late = rig.commands.len();
    rig.input(Input::SensorUp);
    assert_eq!(commands_since(&rig, late), &[Command::DisconnectSensor]);
    rig.input(Input::SensorConnectFailed("timed out".to_owned()));
    assert_eq!(card(&rig, "hr").status, DeviceStatus::Available);
    rig.advance(secs(30));
    assert_eq!(connects_since(&rig, from), 0);
    no_toasts(&rig);
}

#[test]
fn cancel_of_the_simulated_treadmill_and_sensor() {
    let mut rig = stalled();
    rig.ui(UiIntent::ConnectSimulator);
    rig.ui(UiIntent::Connect(SIM_SENSOR_KEY.to_owned()));
    let view = rig.view();
    assert_eq!(view.connection.simulator_status, DeviceStatus::Connecting);
    assert_eq!(card(&rig, SIM_SENSOR_KEY).status, DeviceStatus::Connecting);

    rig.ui(UiIntent::Disconnect(SIMULATOR_KEY.to_owned()));
    rig.ui(UiIntent::Disconnect(SIM_SENSOR_KEY.to_owned()));
    assert_eq!(
        rig.view().connection.simulator_status,
        DeviceStatus::Available
    );
    assert_eq!(card(&rig, SIM_SENSOR_KEY).status, DeviceStatus::Available);
    no_toasts(&rig);
}

#[test]
fn cancel_while_the_simulator_session_is_still_setting_up() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.mute_indications = true;
    rig.ui(UiIntent::ConnectSimulator);
    // The link is up, the session has not finished: the card still says "Connecting".
    assert_eq!(
        rig.view().connection.simulator_status,
        DeviceStatus::Connecting
    );
    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect(SIMULATOR_KEY.to_owned()));
    assert_eq!(commands_since(&rig, from), &[Command::Disconnect]);
    assert_eq!(
        rig.view().connection.simulator_status,
        DeviceStatus::Available
    );
    assert_eq!(rig.view().connection.link, LinkState::Disconnected);
    no_toasts(&rig);
}

#[test]
fn cancel_of_a_reconnect_outside_a_run_lets_the_device_go() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    assert_eq!(
        rig.view().connection.simulator_status,
        DeviceStatus::Connecting,
        "reconnecting"
    );
    let from = rig.commands.len();
    let writes = rig.write_count();
    rig.ui(UiIntent::Disconnect(SIMULATOR_KEY.to_owned()));
    assert_eq!(
        rig.view().connection.simulator_status,
        DeviceStatus::Available
    );
    assert_eq!(rig.view().connection.link, LinkState::Disconnected);
    rig.device.apply(SimOp::RestoreLink);
    rig.advance(secs(60));
    assert_eq!(connects_since(&rig, from), 0, "no attempt after the cancel");
    assert!(rig.writes_since(writes).is_empty());
    no_toasts(&rig);
}

#[test]
fn cancel_before_the_search_finds_a_saved_treadmill() {
    let mut rig = stalled();
    rig.absent.push("tm".to_owned());
    rig.ui(UiIntent::Connect("tm".to_owned()));
    let tm = card(&rig, "tm");
    assert_eq!(tm.status, DeviceStatus::Connecting);
    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    assert_eq!(commands_since(&rig, from), &[Command::Disconnect]);
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Available);
    // The search ends with "not found" after the cancel: not shown.
    rig.input(Input::ConnectFailed("not found".to_owned()));
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Available);
    no_toasts(&rig);
}

#[test]
fn a_second_cancel_changes_nothing() {
    let mut rig = stalled();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    let from = rig.commands.len();
    let saves = rig.stored_devices.len();
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    assert!(
        commands_since(&rig, from).is_empty(),
        "nothing more is sent"
    );
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Available);
    assert_eq!(rig.stored_devices.len(), saves);
    no_toasts(&rig);
}

#[test]
fn a_second_sensor_cancel_changes_nothing() {
    let mut rig = stalled();
    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.ui(UiIntent::Disconnect("hr".to_owned()));
    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect("hr".to_owned()));
    assert!(commands_since(&rig, from).is_empty());
    assert_eq!(card(&rig, "hr").status, DeviceStatus::Available);
    no_toasts(&rig);
}

#[test]
fn cancel_of_the_sensor_leaves_the_connected_treadmill_alone() {
    let mut rig = Rig::connected();
    rig.stall_connects = true;
    rig.ui(UiIntent::Connect(SIM_SENSOR_KEY.to_owned()));
    assert_eq!(card(&rig, SIM_SENSOR_KEY).status, DeviceStatus::Connecting);
    let link = rig.view().connection.link;
    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect(SIM_SENSOR_KEY.to_owned()));
    assert_eq!(link_commands_since(&rig, from), [Command::DisconnectSensor]);
    assert_eq!(
        rig.view().connection.link,
        link,
        "the treadmill link is untouched"
    );
    assert_ne!(
        rig.view().connection.simulator_status,
        DeviceStatus::Available
    );
}

#[test]
fn cancel_of_the_treadmill_leaves_the_connected_sensor_alone() {
    let mut rig = stalled();
    rig.stall_connects = false;
    rig.ui(UiIntent::Connect(SIM_SENSOR_KEY.to_owned()));
    rig.advance(secs(2));
    let sensor = card(&rig, SIM_SENSOR_KEY).status;
    assert_eq!(sensor, DeviceStatus::Connected);
    rig.stall_connects = true;
    rig.ui(UiIntent::Connect("tm".to_owned()));
    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    assert_eq!(commands_since(&rig, from), &[Command::Disconnect]);
    assert_eq!(card(&rig, SIM_SENSOR_KEY).status, DeviceStatus::Connected);
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Available);
}

/// A free run whose link dropped 3 s ago: the treadmill is reconnecting.
fn run_reconnecting() -> Rig {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig
}

#[test]
fn during_a_run_the_treadmill_card_offers_no_cancel() {
    let rig = run_reconnecting();
    let view = rig.view();
    assert_eq!(view.connection.simulator_status, DeviceStatus::Reconnecting);
    assert!(view.notices.link_lost.visible);
}

#[test]
fn a_cancel_of_the_treadmill_during_a_run_changes_nothing() {
    let mut rig = run_reconnecting();
    let from = rig.commands.len();
    let writes = rig.write_count();
    rig.ui(UiIntent::Disconnect(SIMULATOR_KEY.to_owned()));
    assert!(
        !commands_since(&rig, from).contains(&Command::Disconnect),
        "the reconnect goes on"
    );
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::Free, "the run goes on");
    assert_eq!(view.connection.simulator_status, DeviceStatus::Reconnecting);
    assert!(view.notices.link_lost.visible);
    assert!(rig.writes_since(writes).is_empty(), "nothing is written");
    no_toasts(&rig);
    // The machine comes back: the reconnect gate is as strict as ever.
    // Somebody changes the speed meanwhile, so the run does not carry on by itself.
    rig.device.apply(SimOp::ChangeSpeed(-100));
    rig.device.apply(SimOp::RestoreLink);
    rig.advance(secs(10));
    assert!(connects_since(&rig, from) >= 1, "the reconnect went on");
    assert!(
        rig.view().notices.reconnect.visible,
        "the user confirms first"
    );
    assert!(rig.moving_writes_since(writes).is_empty());
}

#[test]
fn stop_held_during_a_reconnect_still_reaches_the_belt_after_a_cancel() {
    let mut rig = run_reconnecting();
    rig.ui(UiIntent::Stop);
    assert!(rig.view().run.stop_latched);
    rig.ui(UiIntent::Disconnect(SIMULATOR_KEY.to_owned()));
    let writes = rig.write_count();
    rig.device.apply(SimOp::RestoreLink);
    rig.advance(secs(10));
    assert!(
        rig.stopped_by_app(writes),
        "the latched Stop reached the machine"
    );
    assert!(rig.moving_writes_since(writes).is_empty());
}

#[test]
fn a_sensor_reconnect_cancelled_during_a_run_lets_the_sensor_go() {
    let mut rig = running_free();
    rig.ui(UiIntent::Connect(SIM_SENSOR_KEY.to_owned()));
    rig.advance(secs(2));
    rig.ui(UiIntent::Sim(SimOp::SensorInRange(false)));
    rig.advance(secs(3));
    assert_eq!(card(&rig, SIM_SENSOR_KEY).status, DeviceStatus::Connecting);
    let writes = rig.write_count();
    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect(SIM_SENSOR_KEY.to_owned()));
    assert_eq!(card(&rig, SIM_SENSOR_KEY).status, DeviceStatus::Available);
    rig.ui(UiIntent::Sim(SimOp::SensorInRange(true)));
    rig.advance(secs(30));
    assert_eq!(connects_since(&rig, from), 0);
    // The run and the treadmill are untouched.
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::Free);
    assert!(!view.notices.link_lost.visible);
    assert!(rig.moving_writes_since(writes).is_empty());
}
