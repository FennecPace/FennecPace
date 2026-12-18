//! Saved devices: what is remembered and when, how saved devices are listed and connected,
//! forgetting, no automatic connect, what was learned about a machine (display only), and the
//! rule that a stored range never reaches the belt.

use fennecpace_core::session::UnixMillis;
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::check::CheckDone;
use crate::model::saved::{LOOKING, Learned, MAX_SAVED, NOT_FOUND, SavedDevice, SavedDevices};
use crate::model::sensor::SIM_SENSOR_KEY;
use crate::model::settings::Settings;
use crate::model::types::{Command, DeviceId, UiIntent};
use crate::model::view::{Capabilities, Device, DeviceKind, DeviceStatus, Support};
use crate::model::{App, CONNECT_RETRY_DELAY, CONNECT_TRIES, Found, FoundKind, Input};

/// The rig's wall clock at its start: Wed 9 Dec 2026, 00:00 UTC.
const START: u64 = 1_796_774_400_000;

fn found(id: &str, kind: FoundKind, name: &str, rssi: i16) -> Found {
    Found {
        id: id.to_owned(),
        kind,
        name: Some(name.to_owned()),
        rssi: Some(rssi),
    }
}

fn saved(id: &str, kind: FoundKind, name: &str, at: u64) -> SavedDevice {
    SavedDevice {
        id: id.to_owned(),
        kind,
        name: name.to_owned(),
        last_used: UnixMillis(at),
        learned: Learned::default(),
    }
}

/// A rig with Bluetooth (reaching the simulated machine and sensor) and these saved devices.
fn rig_with(list: Vec<SavedDevice>, settings: Settings) -> Rig {
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill,machine-check"),
        SimConfig::full_control(),
    );
    rig.app = App::new(
        super::agreed(rig.app.settings().clone()),
        Some("simulated-treadmill,machine-check"),
    )
    .with_saved_devices(SavedDevices::from_list(list));
    rig.bluetooth = true;
    rig
}

/// A saved treadmill "tm" and a saved sensor "hr", neither scanned.
fn rig_with_two() -> Rig {
    rig_with(
        vec![
            saved(
                "tm",
                FoundKind::Treadmill,
                "Home treadmill",
                START - 86_400_000,
            ),
            saved(
                "hr",
                FoundKind::HeartRateSensor,
                "Strap",
                START - 2 * 86_400_000,
            ),
        ],
        super::rig_settings(),
    )
}

fn card(rig: &Rig, id: &str) -> Device {
    let list = rig.view().connection.devices;
    let matching: Vec<Device> = list.into_iter().filter(|d| d.id == id).collect();
    assert_eq!(matching.len(), 1, "{id} is listed once: {matching:?}");
    matching.into_iter().next().unwrap()
}

fn connects(commands: &[Command]) -> usize {
    commands
        .iter()
        .filter(|c| matches!(c, Command::Connect(_) | Command::ConnectSensor(_)))
        .count()
}

fn machine(speed_max: i32, incline_max: i32) -> Capabilities {
    Capabilities {
        known: true,
        data: Support::Yes,
        speed_target: Support::Yes,
        incline_target: Support::Yes,
        speed_min: 100,
        speed_max,
        speed_step: 10,
        incline_max,
        incline_step: 5,
        ..Capabilities::default()
    }
}

// --- listed without a scan ----------------------------------------------------------------

#[test]
fn saved_devices_are_listed_without_a_scan_in_their_kinds_section() {
    let mut rig = rig_with_two();
    rig.advance(secs(1));
    let tm = card(&rig, "tm");
    assert_eq!(tm.kind, DeviceKind::Treadmill);
    assert_eq!(tm.name, "Home treadmill");
    assert_eq!(tm.status, DeviceStatus::Available);
    assert!(tm.saved && !tm.simulated);
    assert_eq!(tm.detail, "Saved · last used yesterday");
    let hr = card(&rig, "hr");
    assert_eq!(hr.kind, DeviceKind::HeartRate);
    assert_eq!(hr.detail, "Saved · last used Mon 7 Dec");
    // The simulated ones are not saved.
    let view = rig.view().connection;
    assert!(
        view.devices
            .iter()
            .filter(|d| d.simulated)
            .all(|d| !d.saved)
    );
}

#[test]
fn a_saved_device_the_scan_found_appears_once_with_live_data() {
    let mut rig = rig_with_two();
    rig.advance(secs(1));
    rig.input(Input::ScanResult(vec![
        found("other", FoundKind::Treadmill, "Gym", -70),
        found("tm", FoundKind::Treadmill, "Home treadmill", -54),
    ]));
    let tm = card(&rig, "tm");
    assert!(tm.saved);
    assert_eq!(tm.detail, "Saved · FTMS · -54 dBm");
    let other = card(&rig, "other");
    assert!(!other.saved);
    assert_eq!(other.detail, "FTMS · -70 dBm");
    // Saved first, then the rest of the scan.
    let order: Vec<String> = rig
        .view()
        .connection
        .devices
        .iter()
        .filter(|d| d.kind == DeviceKind::Treadmill && !d.simulated)
        .map(|d| d.id.clone())
        .collect();
    assert_eq!(order, ["tm", "other"]);
    // The unscanned sensor is still there, once.
    assert_eq!(card(&rig, "hr").detail, "Saved · last used Mon 7 Dec");
}

#[test]
fn scanned_devices_are_listed_nearest_first() {
    let mut rig = rig_with_two();
    rig.advance(secs(1));
    let mut silent = found("silent", FoundKind::Treadmill, "No signal value", 0);
    silent.rssi = None;
    rig.input(Input::ScanResult(vec![
        found("far", FoundKind::Treadmill, "Far", -90),
        silent,
        found("near", FoundKind::Treadmill, "Near", -40),
        found("mid-a", FoundKind::Treadmill, "Mid A", -70),
        found("mid-b", FoundKind::Treadmill, "Mid B", -70),
        found("weakest", FoundKind::Treadmill, "Weakest", i16::MIN),
    ]));
    let order: Vec<String> = rig
        .view()
        .connection
        .devices
        .iter()
        .filter(|d| d.kind == DeviceKind::Treadmill && !d.saved)
        .map(|d| d.id.clone())
        .collect();
    // Equal strengths keep the scan's order; no value counts as the weakest there is.
    assert_eq!(
        order,
        ["near", "mid-a", "mid-b", "far", "silent", "weakest"]
    );
    // The saved treadmill stays above them, found or not.
    let first = rig.view().connection.devices.first().map(|d| d.id.clone());
    assert_eq!(first.as_deref(), Some("tm"));
}

// --- what is stored, and when --------------------------------------------------------------

#[test]
fn a_bluetooth_treadmill_is_saved_once_its_session_is_up() {
    let mut rig = rig_with(Vec::new(), super::rig_settings());
    rig.advance(secs(1));
    rig.input(Input::ScanResult(vec![found(
        "tm",
        FoundKind::Treadmill,
        "Home treadmill",
        -60,
    )]));
    assert!(rig.stored_devices.is_empty(), "a scan saves nothing");
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    let list = rig.app.saved_devices();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "tm");
    assert_eq!(list[0].kind, FoundKind::Treadmill);
    assert_eq!(list[0].name, "Home treadmill");
    assert!(list[0].last_used.0 >= START);
    assert_eq!(rig.stored_devices.last().map(Vec::as_slice), Some(list));
    assert!(card(&rig, "tm").saved);
}

#[test]
fn the_simulator_and_the_simulated_sensor_are_never_saved() {
    let mut rig = rig_with(Vec::new(), super::rig_settings());
    rig.connect();
    rig.ui(UiIntent::Connect(SIM_SENSOR_KEY.to_owned()));
    rig.advance(secs(3));
    assert_eq!(
        rig.view().connection.simulator_status,
        DeviceStatus::InControl
    );
    assert!(
        rig.view().connection.heart_rate > 0,
        "both are really connected"
    );
    assert!(rig.app.saved_devices().is_empty());
    assert!(rig.stored_devices.is_empty());
}

#[test]
fn a_failed_connect_is_not_saved() {
    let mut rig = rig_with(Vec::new(), super::rig_settings());
    rig.bluetooth = false;
    rig.input(Input::ScanResult(vec![
        found("tm", FoundKind::Treadmill, "T", -60),
        found("hr", FoundKind::HeartRateSensor, "S", -60),
    ]));
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.advance(secs(8));
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Failed);
    assert_eq!(card(&rig, "hr").status, DeviceStatus::Failed);
    assert!(rig.app.saved_devices().is_empty());
    assert!(rig.stored_devices.is_empty());
}

#[test]
fn the_same_device_connected_twice_is_one_entry_updated() {
    let mut rig = rig_with(Vec::new(), super::rig_settings());
    rig.input(Input::ScanResult(vec![found(
        "tm",
        FoundKind::Treadmill,
        "T",
        -60,
    )]));
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    let first = rig.app.saved_devices()[0].last_used;
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    rig.advance(secs(60));
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    let list = rig.app.saved_devices();
    assert_eq!(list.len(), 1);
    assert!(list[0].last_used.0 >= first.0 + 60_000);
}

#[test]
fn a_renamed_device_updates_its_stored_name() {
    let mut rig = rig_with(
        vec![saved("tm", FoundKind::Treadmill, "Old name", START)],
        super::rig_settings(),
    );
    rig.input(Input::ScanResult(vec![found(
        "tm",
        FoundKind::Treadmill,
        "New name",
        -60,
    )]));
    assert_eq!(card(&rig, "tm").name, "New name", "the live name is shown");
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    assert_eq!(rig.app.saved_devices()[0].name, "New name");
}

#[test]
fn a_sensor_is_saved_when_it_comes_up_with_its_location() {
    let mut rig = rig_with(Vec::new(), super::rig_settings());
    // The driver's first tick comes at once; the clock is known before any tap.
    rig.advance(secs(1));
    rig.input(Input::ScanResult(vec![found(
        "hr",
        FoundKind::HeartRateSensor,
        "Strap",
        -60,
    )]));
    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.advance(secs(1));
    let list = rig.app.saved_devices();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].kind, FoundKind::HeartRateSensor);
    assert_eq!(list[0].name, "Strap");
    assert_eq!(list[0].learned.location, Some(1), "chest");
    // Next start, no scan: the card says what it is.
    let mut next = rig_with(list.to_vec(), super::rig_settings());
    next.advance(secs(1));
    assert_eq!(
        card(&next, "hr").detail,
        "Saved · chest strap · last used today"
    );
}

#[test]
fn bound_one_past_drops_the_device_used_longest_ago() {
    let list: Vec<SavedDevice> = (0..MAX_SAVED)
        .map(|n| {
            let at = START - 1_000_000 + u64::try_from(n).unwrap();
            saved(&format!("d{n}"), FoundKind::Treadmill, "T", at)
        })
        .collect();
    let mut rig = rig_with(list, super::rig_settings());
    rig.input(Input::ScanResult(vec![found(
        "new",
        FoundKind::Treadmill,
        "N",
        -60,
    )]));
    rig.ui(UiIntent::Connect("new".to_owned()));
    rig.advance(secs(1));
    let list = rig.app.saved_devices();
    assert_eq!(list.len(), MAX_SAVED);
    assert_eq!(list[0].id, "new");
    assert!(list.iter().all(|d| d.id != "d0"), "the oldest went");
    assert!(list.iter().any(|d| d.id == "d1"));
}

// --- connecting a saved device --------------------------------------------------------------

#[test]
fn a_saved_device_no_scan_found_is_looked_for_then_connected() {
    let mut rig = rig_with_two();
    rig.advance(secs(1));
    // As the driver sees it: the connect command, then the find, then the link.
    let out = rig
        .app
        .handle(Input::Ui(UiIntent::Connect("tm".to_owned())));
    assert_eq!(out, [Command::Connect(DeviceId::Ble("tm".to_owned()))]);
    let tm = card(&rig, "tm");
    assert_eq!(tm.status, DeviceStatus::Connecting);
    assert_eq!(tm.detail, LOOKING);
    rig.app.handle(Input::DeviceSeen(found(
        "tm",
        FoundKind::Treadmill,
        "Home treadmill",
        -58,
    )));
    let tm = card(&rig, "tm");
    assert_eq!(tm.status, DeviceStatus::Connecting);
    assert_eq!(tm.detail, "Saved · FTMS · -58 dBm");
    assert!(connects(&rig.commands) == 0, "nothing more was asked for");
}

#[test]
fn a_saved_device_that_is_not_found_gives_the_plain_message() {
    let mut rig = rig_with_two();
    rig.absent = vec!["tm".to_owned(), "hr".to_owned()];
    rig.advance(secs(1));
    let before = rig.app.saved_devices().to_vec();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.advance(CONNECT_RETRY_DELAY * u32::from(CONNECT_TRIES));
    for id in ["tm", "hr"] {
        let c = card(&rig, id);
        assert_eq!(c.status, DeviceStatus::Failed, "{id}");
        assert_eq!(c.detail, NOT_FOUND, "{id}");
        assert!(c.saved, "{id} stays saved");
    }
    let toasts = rig.view().notices.toasts;
    assert!(toasts.iter().any(|t| t.message == NOT_FOUND), "{toasts:?}");
    assert_eq!(
        rig.app.saved_devices(),
        before,
        "a failed connect changes nothing"
    );
    // A retry that works clears the message.
    rig.absent.clear();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    assert_ne!(card(&rig, "tm").detail, NOT_FOUND);
    assert_eq!(rig.view().connection.treadmill_name, "Home treadmill");
}

#[test]
fn a_saved_sensor_connects_on_a_tap_without_a_scan() {
    let mut rig = rig_with_two();
    rig.advance(secs(1));
    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.advance(secs(2));
    assert_eq!(card(&rig, "hr").status, DeviceStatus::Connected);
    assert!(rig.view().connection.heart_rate > 0);
    assert_eq!(rig.app.saved_devices()[0].id, "hr", "moved to the front");
}

// --- no automatic connect -------------------------------------------------------------------

#[test]
fn nothing_connects_by_itself() {
    // The sensor is also the one the settings would reconnect when a scan sees it.
    let settings = Settings {
        hr_sensor: Some("hr".to_owned()),
        ..super::rig_settings()
    };
    let mut rig = rig_with(
        vec![
            saved("tm", FoundKind::Treadmill, "T", START),
            saved("hr", FoundKind::HeartRateSensor, "S", START),
        ],
        settings,
    );
    rig.advance(secs(30));
    assert_eq!(connects(&rig.commands), 0, "{:?}", rig.commands);
    // A scan that finds the treadmill connects nothing either.
    rig.input(Input::ScanResult(vec![found(
        "tm",
        FoundKind::Treadmill,
        "T",
        -50,
    )]));
    rig.advance(secs(5));
    assert_eq!(connects(&rig.commands), 0, "{:?}", rig.commands);
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Available);
}

#[test]
fn a_scan_with_the_stored_sensor_in_range_connects_nothing_until_a_tap() {
    let settings = Settings {
        hr_sensor: Some("hr".to_owned()),
        ..super::rig_settings()
    };
    let mut rig = rig_with(
        vec![saved("hr", FoundKind::HeartRateSensor, "Strap", START)],
        settings,
    );
    rig.input(Input::ScanResult(vec![found(
        "hr",
        FoundKind::HeartRateSensor,
        "Strap",
        -50,
    )]));
    rig.advance(secs(30));
    assert_eq!(connects(&rig.commands), 0, "{:?}", rig.commands);
    let strap = card(&rig, "hr");
    assert_eq!(strap.status, DeviceStatus::Available);
    assert!(
        strap.saved,
        "listed as a saved device with its one-tap connect"
    );
    assert_eq!(rig.view().connection.heart_rate, 0);

    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.advance(secs(2));
    assert_eq!(connects(&rig.commands), 1);
    assert_eq!(card(&rig, "hr").status, DeviceStatus::Connected);
    assert!(rig.view().connection.heart_rate > 0);
}

// --- the treadmill leaves the sensor alone ----------------------------------------------------

/// The saved treadmill and sensor, both connected by the user.
fn treadmill_and_sensor_connected() -> Rig {
    let mut rig = rig_with_two();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.advance(secs(2));
    assert_eq!(card(&rig, "tm").status, DeviceStatus::InControl);
    assert_eq!(card(&rig, "hr").status, DeviceStatus::Connected);
    assert_eq!(rig.app.settings().hr_sensor.as_deref(), Some("hr"));
    rig
}

/// The sensor is still connected, stored and saved, and its heart rate keeps arriving.
fn assert_sensor_untouched(rig: &mut Rig, from: usize) {
    assert!(
        !rig.commands[from..]
            .iter()
            .any(|c| matches!(c, Command::DisconnectSensor | Command::ConnectSensor(_))),
        "{:?}",
        &rig.commands[from..]
    );
    assert_eq!(card(rig, "hr").status, DeviceStatus::Connected);
    assert!(card(rig, "hr").saved);
    assert_eq!(rig.app.settings().hr_sensor.as_deref(), Some("hr"));
    assert!(rig.app.saved_devices().iter().any(|d| d.id == "hr"));
    // Fresh readings: older ones would have gone stale after this long.
    rig.advance(secs(20));
    let view = rig.view().connection;
    assert!(view.heart_rate > 0);
    assert_eq!(view.heart_rate_source, "chest strap");
}

#[test]
fn disconnecting_the_treadmill_leaves_the_sensor_connected_and_stored() {
    let mut rig = treadmill_and_sensor_connected();
    let from = rig.commands.len();
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    rig.advance(secs(5));
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Available);
    assert_sensor_untouched(&mut rig, from);
}

#[test]
fn a_lost_treadmill_link_leaves_the_sensor_connected_and_stored() {
    let mut rig = treadmill_and_sensor_connected();
    let from = rig.commands.len();
    // The treadmill's link breaks and it stays out of reach: its reconnects fail.
    rig.absent.push("tm".to_owned());
    rig.link = None;
    rig.input(Input::LinkDown);
    rig.advance(secs(5));
    assert_eq!(card(&rig, "tm").status, DeviceStatus::Connecting);
    assert_sensor_untouched(&mut rig, from);
}

// --- forgetting -----------------------------------------------------------------------------

#[test]
fn forgetting_removes_the_device_and_stores_the_list() {
    let settings = Settings {
        hr_sensor: Some("hr".to_owned()),
        ..super::rig_settings()
    };
    let mut rig = rig_with(
        vec![
            saved("tm", FoundKind::Treadmill, "T", START),
            saved("hr", FoundKind::HeartRateSensor, "S", START - 1),
        ],
        settings,
    );
    rig.ui(UiIntent::ForgetDevice("hr".to_owned()));
    assert!(rig.view().connection.devices.iter().all(|d| d.id != "hr"));
    assert_eq!(rig.stored_devices.last().map(Vec::len), Some(1));
    assert_eq!(
        rig.app.settings().hr_sensor,
        None,
        "no reconnect after a scan"
    );
    // Unknown ids and repeats change nothing.
    let stored = rig.stored_devices.len();
    rig.ui(UiIntent::ForgetDevice("hr".to_owned()));
    rig.ui(UiIntent::ForgetDevice("zzz".to_owned()));
    assert_eq!(rig.stored_devices.len(), stored);
    // A scanned device that is forgotten stays listed as scanned.
    rig.input(Input::ScanResult(vec![found(
        "tm",
        FoundKind::Treadmill,
        "T",
        -50,
    )]));
    rig.ui(UiIntent::ForgetDevice("tm".to_owned()));
    let tm = card(&rig, "tm");
    assert!(!tm.saved);
    assert_eq!(tm.detail, "FTMS · -50 dBm");
    assert_eq!(rig.stored_devices.last().map(Vec::len), Some(0));
}

#[test]
fn a_connected_device_cannot_be_forgotten() {
    let mut rig = rig_with_two();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.advance(secs(1));
    let stored = rig.stored_devices.len();
    rig.ui(UiIntent::ForgetDevice("tm".to_owned()));
    rig.ui(UiIntent::ForgetDevice("hr".to_owned()));
    assert_eq!(rig.app.saved_devices().len(), 2);
    assert_eq!(rig.stored_devices.len(), stored);
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    rig.ui(UiIntent::ForgetDevice("tm".to_owned()));
    assert_eq!(rig.app.saved_devices().len(), 1);
}

// --- what was learned -------------------------------------------------------------------------

#[test]
fn the_machine_facts_are_stored_at_the_connection_and_shown_after_it() {
    let mut rig = rig_with_two();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    let learned = rig.app.saved_devices()[0].learned.clone();
    assert!(learned.machine.known);
    assert_eq!(learned.machine.speed_max, 2000, "the simulator's range");
    assert_eq!(learned.machine.speed_min, 100);
    assert_eq!(learned.machine.speed_target, Support::Yes);
    assert_eq!(learned.control, Some(true));
    assert_eq!(rig.view().connection.last_machine, learned.machine);
    // Next start without a link: the facts are there, marked as the last connection's.
    let mut next = rig_with(rig.app.saved_devices().to_vec(), super::rig_settings());
    next.advance(secs(1));
    let view = next.view().connection;
    assert!(!view.capabilities.known, "nothing live");
    assert_eq!(view.last_machine.speed_max, 2000);
    assert_eq!(
        view.last_machine_note,
        "Home treadmill, from its last connection: control was granted. Not live: FennecPace \
         reads the machine again when it connects."
    );
}

#[test]
fn stale_stored_facts_are_replaced_by_fresh_ones() {
    let mut stale = saved("tm", FoundKind::Treadmill, "T", START);
    stale.learned.machine = machine(2500, 400);
    stale.learned.control = Some(false);
    let mut rig = rig_with(vec![stale], super::rig_settings());
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    let learned = &rig.app.saved_devices()[0].learned;
    assert_eq!(learned.machine.speed_max, 2000);
    assert_eq!(learned.machine.incline_max, 150);
    assert_eq!(learned.control, Some(true));
    assert!(
        rig.stored_devices
            .last()
            .is_some_and(|l| l[0].learned.machine.speed_max == 2000)
    );
}

#[test]
fn the_cap_can_be_set_to_any_allowed_value_before_connecting() {
    // A saved machine reported 20 km/h; without a link the cap's range is the app's own,
    // so a user whose machine now does 24 km/h can set that before connecting.
    let mut stale = saved("tm", FoundKind::Treadmill, "T", START);
    stale.learned.machine = machine(2000, 150);
    let mut rig = rig_with(vec![stale], super::rig_settings());
    for _ in 0..40 {
        rig.ui(UiIntent::ChangeCapSpeed(50));
    }
    assert_eq!(rig.app.settings().cap_speed, 2500);
    for _ in 0..2 {
        rig.ui(UiIntent::ChangeCapSpeed(-50));
    }
    assert_eq!(rig.app.settings().cap_speed, 2400);
    assert_eq!(
        rig.view().connection.last_machine.speed_max,
        2000,
        "shown only"
    );
    // With a link it is the same: the cap is the user's choice and stays as set, above the
    // machine's 20 km/h, and can still be raised. The belt controller bounds what is written.
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    assert!(rig.view().connection.capabilities.known);
    assert_eq!(rig.app.settings().cap_speed, 2400);
    rig.ui(UiIntent::ChangeCapSpeed(50));
    assert_eq!(rig.app.settings().cap_speed, 2450);
}

/// A stored maximum below the live one never narrows anything: the live range decides.
#[test]
fn a_stored_maximum_below_the_live_one_does_not_lower_the_cap() {
    let mut stale = saved("tm", FoundKind::Treadmill, "T", START);
    stale.learned.machine = machine(1200, 50);
    let settings = Settings {
        cap_speed: 1800,
        ..super::rig_settings()
    };
    let mut rig = rig_with(vec![stale], settings);
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    assert_eq!(rig.app.settings().cap_speed, 1800);
    let bounds = rig.app.belt().speed_bounds().expect("speed writable");
    assert_eq!(
        bounds.highest().centi_kmh(),
        1800,
        "the cap, under the live 20 km/h"
    );
}

/// Tripwire: a stored range wider than what the machine reports on the link cannot widen
/// what is sent. The belt controller gets the fresh range only.
#[test]
fn tripwire_a_stale_stored_range_never_widens_what_is_sent() {
    let mut stale = saved("tm", FoundKind::Treadmill, "T", START);
    stale.learned.machine = machine(2500, 400);
    let settings = Settings {
        cap_speed: 2500,
        cap_incline: 400,
        ..super::rig_settings()
    };
    let mut rig = rig_with(vec![stale], settings);
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    let bounds = rig.app.belt().speed_bounds().expect("speed writable");
    assert_eq!(
        bounds.highest().centi_kmh(),
        2000,
        "the fresh machine maximum"
    );
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let from = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(2500));
    rig.ui(UiIntent::RequestIncline(400));
    rig.advance(secs(40));
    let sent = rig.moving_writes_since(from);
    assert!(!sent.is_empty(), "something was sent");
    for request in sent {
        match request {
            Request::SetTargetSpeed(speed) => assert!(speed <= 2000, "{speed}"),
            Request::SetTargetInclination(incline) => assert!(incline <= 150, "{incline}"),
            _ => {}
        }
    }
    assert!(rig.sim_target() <= 2000);
}

/// Tripwire: the model reads the stored facts only to show them, but for what a control test
/// found out, which reaches the controller as habits and through one type only. No code line of the model
/// that touches the saved list feeds the belt controller, sets the caps or the machine range,
/// and the machine range the app keeps (`self.capabilities`) is set in one place only: from
/// the belt controller's `Effect::Connected`, i.e. from the live link. (The stored facts are
/// also a different type, the display `view::Capabilities`, which the controller cannot take.)
#[test]
fn tripwire_saved_devices_never_reach_the_belt() {
    fn sources(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("src readable") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n == "tests") {
                    continue;
                }
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("readable");
                // Only the code, not the unit tests at the end of a file.
                let code = text
                    .split("#[cfg(test)]\nmod tests {")
                    .next()
                    .unwrap_or("")
                    .to_owned();
                out.push((path.display().to_string(), code));
            }
        }
    }
    let mut files = Vec::new();
    sources(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/model"),
        &mut files,
    );
    assert!(files.len() > 10, "the model's sources were found");
    let touches_saved = |l: &str| {
        ["saved.", ".saved", "learned", "last_machine", "SavedDevice"]
            .iter()
            .any(|w| l.contains(w))
    };
    let feeds_belt = [
        "belt",
        "feed(",
        "Intent::",
        "Gatt",
        "SetCaps",
        "apply_caps",
        "fit_caps",
        "capabilities =",
        "Settings",
    ];
    let mut set_range = 0;
    for (path, code) in &files {
        let lines: Vec<&str> = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect();
        for line in lines.iter().filter(|l| touches_saved(l)) {
            for word in feeds_belt {
                assert!(!line.contains(word), "{path}: `{word}` in: {line}");
            }
        }
        for (at, line) in lines.iter().enumerate() {
            if line.contains("self.capabilities = Some(") {
                set_range += 1;
                assert!(
                    at > 0 && lines[at - 1].contains("Effect::Connected { capabilities"),
                    "{path}: the machine range is set from the live link only: {line}"
                );
            }
        }
    }
    assert_eq!(set_range, 1, "the machine range is set in one place");
    let given = |what: &str| -> usize {
        files
            .iter()
            .map(|(_, code)| code.matches(what).count())
            .sum()
    };
    assert_eq!(given("belt.set_habits("), given("belt.set_habits(habits)"));
    assert_eq!(
        given("fn habits(&self) -> Habits"),
        1,
        "bounded in one place"
    );
    let saved = include_str!("../saved.rs");
    let code = saved.split("#[cfg(test)]").next().unwrap_or("");
    for word in ["belt", "Belt", "Gatt", "Effect", "feed(", "Command"] {
        assert!(
            !code
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .any(|l| l.contains(word)),
            "saved.rs names {word}"
        );
    }
}

// --- check my treadmill and privacy ---------------------------------------------------------

#[test]
fn a_saved_treadmill_can_be_checked_and_its_report_has_no_id() {
    let mut rig = rig_with_two();
    rig.advance(secs(1));
    rig.ui(UiIntent::CheckDevice("tm".to_owned()));
    assert_eq!(rig.checking, Some(DeviceId::Ble("tm".to_owned())));
    // A sensor is not a treadmill to check.
    let mut rig2 = rig_with_two();
    rig2.ui(UiIntent::CheckDevice("hr".to_owned()));
    assert_eq!(rig2.checking, None);
    // The report the check exports: the device's id and address are redacted, and nothing
    // from the saved list is added to it.
    let (mut done, _) = super::inspect_simulator(fennecpace_scan::sim::Profile::FullControl);
    let secret = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01";
    if let Some(device) = done.report.selected_device.as_mut() {
        device.id = secret.to_owned();
        device.address = "AA:BB:CC:DD:EE:01".to_owned();
    }
    rig.checking = None;
    rig.input(Input::CheckDone(Box::new(CheckDone { ..done })));
    rig.ui(UiIntent::ExportCheck);
    let (_, text) = rig.exports.last().expect("exported").clone();
    assert!(!text.contains(secret), "{text}");
    assert!(!text.contains("AA:BB:CC:DD:EE:01"));
    assert!(!text.contains("AA_BB_CC_DD_EE_01"));
    assert!(!text.contains("last-used"));
    assert!(
        !text.contains("Home treadmill"),
        "the saved name is not added"
    );
}

#[test]
fn after_a_disconnect_the_facts_are_shown_as_the_last_connections() {
    let mut rig = rig_with_two();
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    assert!(
        rig.view().connection.capabilities.known,
        "live while linked"
    );
    rig.ui(UiIntent::Disconnect("tm".to_owned()));
    rig.advance(secs(1));
    let view = rig.view().connection;
    assert!(!view.capabilities.known, "nothing live without a link");
    assert_eq!(view.last_machine.speed_max, 2000);
    // The range of the last link does not bound the cap, no more than a live one does.
    for _ in 0..20 {
        rig.ui(UiIntent::ChangeCapSpeed(50));
    }
    assert_eq!(rig.app.settings().cap_speed, 2200);
}

// --- recognising a saved device seen again --------------------------------------------------

fn found_unnamed(id: &str, kind: FoundKind) -> Found {
    Found {
        id: id.to_owned(),
        kind,
        name: None,
        rssi: Some(-60),
    }
}

fn bluetooth_ids(rig: &Rig) -> Vec<(String, bool)> {
    rig.view()
        .connection
        .devices
        .iter()
        .filter(|d| !d.simulated)
        .map(|d| (d.id.clone(), d.saved))
        .collect()
}

#[test]
fn a_saved_device_with_a_new_id_is_recognised_by_kind_and_exact_name() {
    let mut rig = rig_with(
        vec![saved("old", FoundKind::Treadmill, "Treadmill 4", START)],
        super::rig_settings(),
    );
    rig.input(Input::ScanResult(vec![found(
        "new",
        FoundKind::Treadmill,
        "Treadmill 4",
        -60,
    )]));
    // One card, under the id the scan gives now, marked saved, with live data.
    assert_eq!(bluetooth_ids(&rig), [("new".to_owned(), true)]);
    assert_eq!(card(&rig, "new").detail, "Saved · FTMS · -60 dBm");
    // Connecting it moves the saved entry to the new id: still one entry.
    rig.ui(UiIntent::Connect("new".to_owned()));
    rig.advance(secs(1));
    let list = rig.app.saved_devices();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "new");
}

#[test]
fn the_id_wins_over_the_name() {
    // The scan finds the saved id under another name, and a stranger with the saved name.
    let mut rig = rig_with(
        vec![saved("tm", FoundKind::Treadmill, "Treadmill 4", START)],
        super::rig_settings(),
    );
    rig.input(Input::ScanResult(vec![
        found("tm", FoundKind::Treadmill, "Renamed", -60),
        found("other", FoundKind::Treadmill, "Treadmill 4", -60),
    ]));
    assert_eq!(
        bluetooth_ids(&rig),
        [("tm".to_owned(), true), ("other".to_owned(), false)]
    );
}

#[test]
fn a_name_match_needs_the_same_kind_and_the_exact_name() {
    let mut rig = rig_with(
        vec![saved("old", FoundKind::Treadmill, "Treadmill 4", START)],
        super::rig_settings(),
    );
    rig.input(Input::ScanResult(vec![
        found("hr", FoundKind::HeartRateSensor, "Treadmill 4", -60),
        found("case", FoundKind::Treadmill, "treadmill 4", -60),
        found("space", FoundKind::Treadmill, "Treadmill 4 ", -60),
    ]));
    let ids = bluetooth_ids(&rig);
    assert!(ids.contains(&("old".to_owned(), true)), "{ids:?}");
    for id in ["hr", "case", "space"] {
        assert!(ids.contains(&(id.to_owned(), false)), "{id}: {ids:?}");
    }
}

#[test]
fn two_scanned_devices_with_the_saved_name_match_none() {
    let mut rig = rig_with(
        vec![saved("old", FoundKind::Treadmill, "Treadmill 4", START)],
        super::rig_settings(),
    );
    rig.input(Input::ScanResult(vec![
        found("a", FoundKind::Treadmill, "Treadmill 4", -60),
        found("b", FoundKind::Treadmill, "Treadmill 4", -70),
    ]));
    assert_eq!(
        bluetooth_ids(&rig),
        [
            ("old".to_owned(), true),
            ("a".to_owned(), false),
            ("b".to_owned(), false)
        ]
    );
    // The user picks one: that one is a new entry; the old one is left alone, not guessed.
    rig.ui(UiIntent::Connect("a".to_owned()));
    rig.advance(secs(1));
    let ids: Vec<&str> = rig
        .app
        .saved_devices()
        .iter()
        .map(|d| d.id.as_str())
        .collect();
    assert_eq!(ids, ["a", "old"]);
}

#[test]
fn two_saved_devices_with_the_same_kind_and_name_are_not_guessed() {
    let mut rig = rig_with(
        vec![
            saved("one", FoundKind::Treadmill, "Treadmill 4", START),
            saved("two", FoundKind::Treadmill, "Treadmill 4", START - 1),
        ],
        super::rig_settings(),
    );
    rig.input(Input::ScanResult(vec![found(
        "new",
        FoundKind::Treadmill,
        "Treadmill 4",
        -60,
    )]));
    assert_eq!(
        bluetooth_ids(&rig),
        [
            ("one".to_owned(), true),
            ("two".to_owned(), true),
            ("new".to_owned(), false)
        ]
    );
    rig.ui(UiIntent::Connect("new".to_owned()));
    rig.advance(secs(1));
    let mut ids: Vec<&str> = rig
        .app
        .saved_devices()
        .iter()
        .map(|d| d.id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        ["new", "one", "two"],
        "a new entry; neither old one moved"
    );
    // A device of another kind with that name is no candidate either.
    rig.input(Input::ScanResult(vec![found(
        "strap",
        FoundKind::HeartRateSensor,
        "Treadmill 4",
        -60,
    )]));
    assert!(bluetooth_ids(&rig).contains(&("two".to_owned(), true)));
    assert!(bluetooth_ids(&rig).contains(&("strap".to_owned(), false)));
}

#[test]
fn a_device_without_a_name_is_matched_by_id_only() {
    let mut rig = rig_with(
        vec![saved("old", FoundKind::HeartRateSensor, "", START)],
        super::rig_settings(),
    );
    rig.input(Input::ScanResult(vec![found_unnamed(
        "new",
        FoundKind::HeartRateSensor,
    )]));
    assert_eq!(
        bluetooth_ids(&rig),
        [("old".to_owned(), true), ("new".to_owned(), false)]
    );
    assert_eq!(card(&rig, "old").name, "Heart-rate sensor");
    // Seen again under its id: one card, still saved.
    rig.input(Input::ScanResult(vec![found_unnamed(
        "old",
        FoundKind::HeartRateSensor,
    )]));
    assert_eq!(bluetooth_ids(&rig), [("old".to_owned(), true)]);
}

#[test]
fn an_empty_store_lists_no_saved_device() {
    let mut rig = rig_with(Vec::new(), super::rig_settings());
    rig.advance(secs(1));
    assert!(bluetooth_ids(&rig).is_empty());
    let view = rig.view().connection;
    assert!(!view.last_machine.known);
    assert!(view.last_machine_note.is_empty());
}

#[test]
fn forgetting_a_recognised_device_forgets_its_saved_entry() {
    let mut rig = rig_with(
        vec![saved("old", FoundKind::Treadmill, "Treadmill 4", START)],
        super::rig_settings(),
    );
    rig.input(Input::ScanResult(vec![found(
        "new",
        FoundKind::Treadmill,
        "Treadmill 4",
        -60,
    )]));
    rig.ui(UiIntent::ForgetDevice("new".to_owned()));
    assert!(rig.app.saved_devices().is_empty());
    assert_eq!(bluetooth_ids(&rig), [("new".to_owned(), false)]);
}

/// Tripwire: the exported check report is built from the check alone. The code that builds,
/// holds and writes it never names the saved devices or their file, and the scan library the
/// report comes from cannot reach the app's store (it does not depend on the app).
#[test]
fn tripwire_the_store_never_goes_into_the_report() {
    for (file, source) in [
        ("export.rs", include_str!("../../export.rs")),
        ("model/check.rs", include_str!("../check.rs")),
        ("driver/check.rs", include_str!("../../driver/check.rs")),
    ] {
        for word in [
            "SavedDevice",
            "saved_devices",
            "self.saved",
            "persist::devices",
            "devices.json",
            "learned",
            "last_machine",
        ] {
            assert!(!source.contains(word), "{file} names {word}");
        }
    }
    let scan = include_str!("../../../../scan/Cargo.toml");
    assert!(
        !scan
            .lines()
            .any(|l| l.trim_start().starts_with("fennecpace.") || l.contains("crates/app")),
        "the scan library depends on the app"
    );
}

#[test]
fn a_device_that_sends_no_name_is_saved_without_one() {
    let mut rig = rig_with(Vec::new(), super::rig_settings());
    rig.advance(secs(1));
    rig.input(Input::ScanResult(vec![found_unnamed(
        "hr",
        FoundKind::HeartRateSensor,
    )]));
    rig.ui(UiIntent::Connect("hr".to_owned()));
    rig.advance(secs(1));
    let list = rig.app.saved_devices();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "", "the placeholder is not stored as a name");
    assert_eq!(card(&rig, "hr").name, "Heart-rate sensor");
}
