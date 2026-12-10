//! A separate heart-rate sensor next to the treadmill: connect, source priority, stale and
//! contact rules, reconnect, the stored sensor, the `heart-rate-sensor` flag, and the rule that
//! the sensor never reaches the belt.

use fennecpace_sim::{SimConfig, SimulatedTreadmill};

use super::{Rig, secs};
use crate::model::sensor::SIM_SENSOR_KEY;
use crate::model::settings::Settings;
use crate::model::types::{Command, SimOp, UiIntent};
use crate::model::view::{DeviceKind, DeviceStatus};
use crate::model::{Found, FoundKind, Input};
use crate::simulator::SimDevice;

/// A rig whose simulated treadmill has no heart-rate field of its own.
fn rig_without_treadmill_hr() -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.device = SimDevice {
        sim: SimulatedTreadmill::new(SimConfig::full_control()),
        link_blocked: false,
    };
    rig
}

fn sensor_status(rig: &Rig) -> Option<DeviceStatus> {
    rig.view()
        .connection
        .devices
        .iter()
        .find(|d| d.id == SIM_SENSOR_KEY)
        .map(|d| d.status)
}

fn connect_sensor(rig: &mut Rig) {
    rig.ui(UiIntent::Connect(SIM_SENSOR_KEY.to_owned()));
    rig.advance(secs(2));
}

/// Treadmill without its own heart rate, free run at 10 km/h, sensor connected.
fn running_with_sensor_only() -> Rig {
    let mut rig = rig_without_treadmill_hr();
    rig.connect();
    connect_sensor(&mut rig);
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    rig
}

#[test]
fn the_simulated_sensor_is_listed_as_a_heart_rate_device() {
    let rig = Rig::new(SimConfig::full_control());
    let view = rig.view().connection;
    assert!(view.hr_sensors_enabled);
    let entry = view
        .devices
        .iter()
        .find(|d| d.id == SIM_SENSOR_KEY)
        .expect("listed");
    assert_eq!(entry.kind, DeviceKind::HeartRate);
    assert_eq!(entry.status, DeviceStatus::Available);
}

#[test]
fn a_connected_sensor_shows_its_heart_rate_without_a_treadmill() {
    let mut rig = Rig::new(SimConfig::full_control());
    assert_eq!(rig.view().connection.heart_rate, 0);
    connect_sensor(&mut rig);
    let view = rig.view().connection;
    assert_eq!(sensor_status(&rig), Some(DeviceStatus::Connected));
    assert!(view.heart_rate > 0);
    assert_eq!(view.heart_rate_source, "chest strap");
    assert!(
        view.heart_rate_detail.contains("connected"),
        "{}",
        view.heart_rate_detail
    );
}

#[test]
fn the_sensor_heart_rate_reaches_telemetry_chart_laps_and_history() {
    let mut rig = running_with_sensor_only();
    let view = rig.view();
    assert!(view.run.telemetry.heart_rate > 0);
    assert!(view.run.telemetry.hr_zone > 0);
    assert!(view.run.chart_has_hr);
    rig.ui(UiIntent::Lap);
    rig.advance(secs(20));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    let history = rig.view().history;
    assert_eq!(history.runs.len(), 1);
    assert!(history.runs[0].avg_hr > 0);
    assert!(history.detail.laps.iter().all(|l| l.avg_hr > 0));
    assert!(history.detail.chart.iter().any(|p| p.heart_rate > 0));
}

#[test]
fn contact_lost_is_a_dash_and_a_gap() {
    let mut rig = running_with_sensor_only();
    rig.ui(UiIntent::Sim(SimOp::SensorContact(false)));
    rig.advance(secs(2));
    let view = rig.view();
    assert_eq!(view.run.telemetry.heart_rate, 0);
    assert_eq!(view.connection.heart_rate_source, "");
    assert!(
        view.connection
            .heart_rate_detail
            .contains("no skin contact")
    );
    assert_eq!(view.run.chart.last().map(|p| p.heart_rate), Some(0));
    rig.ui(UiIntent::Sim(SimOp::SensorContact(true)));
    rig.advance(secs(2));
    assert!(rig.view().run.telemetry.heart_rate > 0);
}

#[test]
fn without_contact_the_treadmill_value_is_shown() {
    // This treadmill reports its own heart rate as well.
    let mut rig = Rig::connected();
    connect_sensor(&mut rig);
    assert_eq!(rig.view().connection.heart_rate_source, "chest strap");
    rig.ui(UiIntent::Sim(SimOp::SensorContact(false)));
    rig.advance(secs(2));
    let view = rig.view().connection;
    assert!(view.heart_rate > 0);
    assert_eq!(view.heart_rate_source, "treadmill");
    assert!(
        view.heart_rate_detail.contains("treadmill"),
        "{}",
        view.heart_rate_detail
    );
}

#[test]
fn a_sensor_that_leaves_reconnects_when_it_is_back() {
    let mut rig = running_with_sensor_only();
    rig.ui(UiIntent::Sim(SimOp::SensorInRange(false)));
    rig.advance(secs(1));
    assert_eq!(
        rig.view().run.telemetry.heart_rate,
        0,
        "no value, not the last one"
    );
    assert_eq!(sensor_status(&rig), Some(DeviceStatus::Connecting));
    // Attempts fail while it is away; the run is not touched.
    rig.advance(secs(10));
    assert_eq!(sensor_status(&rig), Some(DeviceStatus::Connecting));
    rig.ui(UiIntent::Sim(SimOp::SensorInRange(true)));
    // The backoff is at most 30 s.
    rig.advance(secs(31));
    assert_eq!(sensor_status(&rig), Some(DeviceStatus::Connected));
    assert!(rig.view().run.telemetry.heart_rate > 0);
}

#[test]
fn a_stale_sensor_value_is_not_shown() {
    let mut rig = Rig::new(SimConfig::full_control());
    connect_sensor(&mut rig);
    assert!(rig.view().connection.heart_rate > 0);
    // A reading now; then the model's clock moves on and the sensor sends nothing.
    rig.input(Input::SensorMeasurement(vec![0x06, 150]));
    rig.tick_model(secs(5));
    assert_eq!(rig.view().connection.heart_rate, 150, "5 s is still fresh");
    rig.tick_model(std::time::Duration::from_millis(1));
    assert_eq!(rig.view().connection.heart_rate, 0);
}

#[test]
fn the_sensor_is_remembered_and_reconnected_at_start() {
    let mut rig = Rig::new(SimConfig::full_control());
    connect_sensor(&mut rig);
    let saved = rig
        .commands
        .iter()
        .rev()
        .find_map(|c| match c {
            Command::SaveSettings(s) => Some(s.clone()),
            _ => None,
        })
        .expect("saved");
    assert_eq!(saved.hr_sensor.as_deref(), Some(SIM_SENSOR_KEY));

    let mut next = Rig::with(
        saved,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    next.advance(secs(2));
    assert_eq!(sensor_status(&next), Some(DeviceStatus::Connected));
    assert!(next.view().connection.heart_rate > 0);
}

#[test]
fn disconnect_forgets_the_sensor() {
    let mut rig = Rig::new(SimConfig::full_control());
    connect_sensor(&mut rig);
    rig.ui(UiIntent::Disconnect(SIM_SENSOR_KEY.to_owned()));
    assert_eq!(sensor_status(&rig), Some(DeviceStatus::Available));
    assert_eq!(rig.app.settings().hr_sensor, None);
    assert!(matches!(
        rig.commands.last(),
        Some(Command::SaveSettings(s)) if s.hr_sensor.is_none()
    ));
    rig.advance(secs(60));
    assert_eq!(sensor_status(&rig), Some(DeviceStatus::Available));
    assert_eq!(rig.view().connection.heart_rate, 0);
}

#[test]
fn a_stored_bluetooth_sensor_reconnects_when_a_scan_sees_it() {
    let settings = Settings {
        hr_sensor: Some("AA:BB".to_owned()),
        ..Settings::default()
    };
    let mut rig = Rig::with(settings, None, SimConfig::full_control());
    rig.advance(secs(1));
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::ConnectSensor(_)))
    );
    let found = |id: &str, kind| Found {
        id: id.to_owned(),
        kind,
        name: Some("Strap".to_owned()),
        rssi: Some(-60),
    };
    rig.input(Input::ScanResult(vec![
        found("tm", FoundKind::Treadmill),
        found("AA:BB", FoundKind::HeartRateSensor),
    ]));
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::ConnectSensor(crate::model::sensor::SensorId::Ble(id)) if id == "AA:BB"
    )));
    // The rig has no Bluetooth: the automatic connect fails like a user's.
    let view = rig.view().connection;
    let strap = view
        .devices
        .iter()
        .find(|d| d.id == "AA:BB")
        .expect("listed");
    assert_eq!(strap.status, DeviceStatus::Failed);
    assert_eq!(strap.kind, DeviceKind::HeartRate);
    assert!(
        view.devices
            .iter()
            .any(|d| d.id == "tm" && d.kind == DeviceKind::Treadmill)
    );
}

#[test]
fn the_flag_gates_the_list_and_connect_only() {
    let settings = Settings {
        features_off: vec!["heart-rate-sensor".to_owned()],
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    let view = rig.view().connection;
    assert!(!view.hr_sensors_enabled);
    assert!(view.devices.iter().all(|d| d.kind != DeviceKind::HeartRate));
    rig.ui(UiIntent::Connect(SIM_SENSOR_KEY.to_owned()));
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::ConnectSensor(_)))
    );
    // Switched back on in Settings: the list is back.
    rig.ui(UiIntent::SetFeature("heart-rate-sensor".to_owned(), true));
    assert!(rig.view().connection.hr_sensors_enabled);
    assert!(rig.app.settings().features_off.is_empty());
}

#[test]
fn sensor_faults_need_the_simulated_sensor_except_restoring() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::Sim(SimOp::SensorContact(false)));
    assert!(rig.commands.is_empty());
    rig.ui(UiIntent::Sim(SimOp::SensorInRange(true)));
    assert_eq!(rig.commands, [Command::Sim(SimOp::SensorInRange(true))]);
}

// --- the sensor never reaches the belt ----------------------------------------------------

#[test]
fn sensor_inputs_never_produce_a_treadmill_command() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let writes = rig.write_count();
    let mut app_out = Vec::new();
    for input in [
        Input::Ui(UiIntent::Connect(SIM_SENSOR_KEY.to_owned())),
        Input::SensorUp,
        Input::SensorLocation(vec![1]),
        Input::SensorMeasurement(vec![0x06, 200]),
        Input::SensorMeasurement(vec![0x01, 0xFF, 0xFF]),
        Input::SensorMeasurement(vec![0x04, 0]),
        Input::SensorMeasurement(Vec::new()),
        Input::SensorDown,
        Input::SensorConnectFailed("gone".to_owned()),
    ] {
        app_out.extend(rig.app.handle(input));
    }
    assert!(
        app_out.iter().all(|c| matches!(
            c,
            Command::ConnectSensor(_) | Command::DisconnectSensor | Command::SaveSettings(_)
        )),
        "{app_out:?}"
    );
    assert_eq!(rig.write_count(), writes);
}

#[test]
fn tripwire_the_sensor_module_cannot_reach_the_belt() {
    // The part of the file before its tests.
    let source = include_str!("../sensor.rs");
    let code: String = source
        .split("#[cfg(test)]")
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    for word in [
        "belt",
        "Belt",
        "Intent",
        "Gatt",
        "Effect",
        "feed(",
        "Command::Connect(",
        "Speed",
        "Incline",
    ] {
        assert!(!code.contains(word), "sensor.rs names {word}");
    }
    // The model reads the sensor only through these calls; none of them is near the belt
    // controller's inputs.
    let model = include_str!("../mod.rs");
    for line in model.lines().filter(|l| l.contains("self.sensor.")) {
        assert!(
            !line.contains("belt") && !line.contains("feed(") && !line.contains("Intent::"),
            "{line}"
        );
    }
    let reads = model.matches("self.sensor.bpm()").count();
    assert_eq!(reads, 2, "heart_rate() and heart_rate_source() only");
}
