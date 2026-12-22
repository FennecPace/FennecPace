//! The foot pod's platform-free parts: table, answers, states, notes, error mapping, adapter
//! choice, and that the code never reaches for the treadmill.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::time::{Duration, Instant};

use super::adapter::{AdapterFacts, choose};
use super::errors::{self, AttError, Step, clean_name, state_for};
use super::server::{
    ANSWER_TIMEOUT, ANY_DEVICE, COUNT_EVERY, Effect, MAX_CLIENTS, MAX_NOTES_PER_START, MAX_TAGS,
    Request, Server, WriteKind, hex,
};
use super::table::{self, Chr, Service, uuid_string};
use super::{Config, PeripheralState, Signal};
use crate::gatt::expand;
use crate::rsc;

const WATCH: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01";
const OTHER: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_02";
const THIRD: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_03";

fn config() -> Config {
    Config {
        software_revision: "0.1.0".to_owned(),
    }
}

/// The Set Cumulative Value request for this total, 1/10 m.
fn set_cumulative_value(total: u32) -> Vec<u8> {
    let mut request = vec![rsc::OP_SET_CUMULATIVE_VALUE];
    request.extend_from_slice(&total.to_le_bytes());
    request
}

fn started() -> Server {
    let mut server = Server::new(config());
    server.begin();
    server.advertising_started(Some(table::LOCAL_NAME));
    server.take();
    server
}

fn states(effects: &[Effect]) -> Vec<PeripheralState> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Signal(Signal::State(s)) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn notes(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Signal(Signal::Note(n)) => Some(n.clone()),
            _ => None,
        })
        .collect()
}

fn at(device: &str) -> Request<'_> {
    Request::of(Some(device))
}

/// A served device with indications on the control point enabled.
fn ready_for_control() -> Server {
    let mut server = started();
    server
        .subscription(Chr::ControlPoint, ANY_DEVICE, true)
        .expect("indicates");
    assert!(server.read(Chr::Feature, at(WATCH)).is_ok());
    server.take();
    server
}

// --- table ---------------------------------------------------------------------------------

#[test]
fn the_table_is_the_android_table() {
    assert_eq!(Service::Rsc.uuid16(), 0x1814);
    assert_eq!(Service::DeviceInformation.uuid16(), 0x180A);
    let rsc: Vec<(u16, &[&str])> = Service::Rsc
        .characteristics()
        .iter()
        .map(|c| (c.uuid16(), c.flags()))
        .collect();
    assert_eq!(
        rsc,
        [
            (0x2A53, &["notify"][..]),
            (0x2A54, &["read"][..]),
            (0x2A5D, &["read"][..]),
            (0x2A55, &["write", "indicate"][..]),
        ]
    );
    let dis: Vec<(u16, &[&str])> = Service::DeviceInformation
        .characteristics()
        .iter()
        .map(|c| (c.uuid16(), c.flags()))
        .collect();
    assert_eq!(
        dis,
        [
            (0x2A29, &["read"][..]),
            (0x2A24, &["read"][..]),
            (0x2A28, &["read"][..]),
        ]
    );
    for service in Service::ALL {
        for chr in service.characteristics() {
            assert_eq!(chr.service(), service);
        }
    }
}

#[test]
fn the_values_are_the_android_values() {
    // FootPodServer.kt: FEATURE_VALUE, LOCATION_VALUE, readValue().
    let c = config();
    assert_eq!(Chr::Feature.read_value(&c), Some(vec![0x06, 0x00]));
    assert_eq!(Chr::SensorLocation.read_value(&c), Some(vec![0x01]));
    assert_eq!(
        Chr::Manufacturer.read_value(&c),
        Some(b"FennecPace".to_vec())
    );
    assert_eq!(Chr::Model.read_value(&c), Some(b"Foot pod".to_vec()));
    assert_eq!(Chr::Software.read_value(&c), Some(b"0.1.0".to_vec()));
    assert_eq!(Chr::Measurement.read_value(&c), None);
    assert_eq!(Chr::ControlPoint.read_value(&c), None);
    assert_eq!(table::LOCAL_NAME, "FennecPace");
}

#[test]
fn uuids_are_written_in_full() {
    assert_eq!(uuid_string(0x1814), "00001814-0000-1000-8000-00805f9b34fb");
    assert_eq!(uuid_string(0x2A53), "00002a53-0000-1000-8000-00805f9b34fb");
    assert_eq!(table::short(Chr::ControlPoint), "0x2A55");
    assert_eq!(expand(0x1814), rsc::SERVICE_UUID);
    assert_eq!(expand(0x2A55), rsc::CONTROL_POINT_UUID);
    assert_eq!(
        format!("{:032x}", expand(0x180A)),
        uuid_string(0x180A).replace('-', "")
    );
}

// --- reads -----------------------------------------------------------------------------------

#[test]
fn a_read_answers_from_the_offset() {
    let mut server = started();
    let name = b"FennecPace".len();
    assert_eq!(
        server.read(Chr::Manufacturer, at(WATCH)),
        Ok(b"FennecPace".to_vec())
    );
    let mut request = at(WATCH);
    request.offset = 6;
    assert_eq!(
        server.read(Chr::Manufacturer, request),
        Ok(b"Pace".to_vec())
    );
    request.offset = u16::try_from(name).expect("short");
    assert_eq!(server.read(Chr::Manufacturer, request), Ok(Vec::new()));
    request.offset += 1;
    assert_eq!(
        server.read(Chr::Manufacturer, request),
        Err(AttError::InvalidOffset)
    );
    request.offset = u16::MAX;
    assert_eq!(
        server.read(Chr::Manufacturer, request),
        Err(AttError::InvalidOffset)
    );
}

#[test]
fn a_characteristic_without_a_value_is_not_readable() {
    let mut server = started();
    assert_eq!(
        server.read(Chr::Measurement, at(WATCH)),
        Err(AttError::NotPermitted)
    );
    assert_eq!(
        server.read(Chr::ControlPoint, at(WATCH)),
        Err(AttError::NotPermitted)
    );
}

// --- clients ---------------------------------------------------------------------------------

#[test]
fn a_third_device_is_refused_and_advertising_pauses_at_the_limit() {
    let mut server = started();
    assert!(server.read(Chr::Feature, at(WATCH)).is_ok());
    assert_eq!(states(&server.take()), [PeripheralState::Connected]);
    assert!(server.read(Chr::Feature, at(OTHER)).is_ok());
    let effects = server.take();
    assert!(effects.contains(&Effect::PauseAdvertising));
    assert_eq!(MAX_CLIENTS, 2);
    assert_eq!(
        server.read(Chr::Feature, at(THIRD)),
        Err(AttError::NotPermitted)
    );
    assert!(
        notes(&server.take())
            .iter()
            .any(|n| n == "device 3 refused: 2 devices served")
    );
    // One leaves: advertising again, and the third is served.
    server.device_connected(OTHER, false);
    let effects = server.take();
    assert!(effects.contains(&Effect::ResumeAdvertising));
    assert!(server.read(Chr::Feature, at(THIRD)).is_ok());
}

#[test]
fn the_last_device_leaving_reports_advertising() {
    let mut server = started();
    assert!(server.read(Chr::Feature, at(WATCH)).is_ok());
    server.take();
    server.device_connected(WATCH, false);
    let effects = server.take();
    assert_eq!(states(&effects), [PeripheralState::Advertising]);
    assert_eq!(notes(&effects), ["device 1 disconnected (was served)"]);
}

#[test]
fn a_device_that_made_no_request_changes_nothing() {
    let mut server = started();
    server.device_connected(WATCH, true);
    server.device_connected(WATCH, false);
    let effects = server.take();
    assert!(states(&effects).is_empty());
    assert_eq!(
        notes(&effects),
        [
            "device 1 connected",
            "device 1 disconnected (made no request)"
        ]
    );
}

// --- states ----------------------------------------------------------------------------------

#[test]
fn states_follow_the_watch() {
    let mut server = Server::new(config());
    server.begin();
    server.advertising_started(Some(table::LOCAL_NAME));
    assert_eq!(states(&server.take()), [PeripheralState::Advertising]);
    assert!(server.read(Chr::Feature, at(WATCH)).is_ok());
    assert_eq!(states(&server.take()), [PeripheralState::Connected]);
    server
        .subscription(Chr::Measurement, ANY_DEVICE, true)
        .expect("notifies");
    let effects = server.take();
    assert_eq!(states(&effects), [PeripheralState::Subscribed]);
    assert_eq!(notes(&effects), ["StartNotify 0x2A53"]);
    // A repeat is not reported twice.
    server
        .subscription(Chr::Measurement, ANY_DEVICE, true)
        .expect("notifies");
    assert!(states(&server.take()).is_empty());
    server
        .subscription(Chr::Measurement, ANY_DEVICE, false)
        .expect("stops");
    let effects = server.take();
    assert_eq!(states(&effects), [PeripheralState::Connected]);
    assert_eq!(notes(&effects), ["StopNotify 0x2A53"]);
    server.end(PeripheralState::Off);
    assert_eq!(states(&server.take()), [PeripheralState::Off]);
}

#[test]
fn a_subscription_left_behind_is_not_sending() {
    let mut server = started();
    assert!(server.read(Chr::Feature, at(WATCH)).is_ok());
    server
        .subscription(Chr::Measurement, ANY_DEVICE, true)
        .expect("notifies");
    server.take();
    // A bonded watch leaves; BlueZ keeps its subscription and calls no StopNotify.
    server.device_connected(WATCH, false);
    assert_eq!(states(&server.take()), [PeripheralState::Advertising]);
    // It comes back: served again at once, and subscribed.
    server.device_connected(WATCH, true);
    assert_eq!(states(&server.take()), [PeripheralState::Subscribed]);
}

#[test]
fn only_notifying_characteristics_subscribe() {
    let mut server = started();
    assert_eq!(
        server.subscription(Chr::Feature, ANY_DEVICE, true),
        Err(AttError::NotSupported)
    );
}

#[test]
fn a_failure_reason_may_repeat() {
    let mut server = started();
    server.end(PeripheralState::Failed("x".to_owned()));
    server.begin();
    server.end(PeripheralState::Failed("x".to_owned()));
    let mut server2 = started();
    server2.end(PeripheralState::Unavailable("y".to_owned()));
    server2.end(PeripheralState::Unavailable("y".to_owned()));
    assert_eq!(states(&server2.take()).len(), 2);
}

#[test]
fn nothing_is_reported_while_not_started() {
    let mut server = Server::new(config());
    server.advertising_started(Some(table::LOCAL_NAME));
    server.device_connected(WATCH, true);
    server.send(&[0x02, 0, 0, 0, 1, 0, 0, 0], Instant::now());
    assert!(server.take().is_empty());
}

// --- control point ---------------------------------------------------------------------------

#[test]
fn set_cumulative_value_is_answered_and_applied() {
    let mut server = ready_for_control();
    let now = Instant::now();
    server.send(&[0x02, 0, 0, 0, 100, 0, 0, 0], now);
    let request = set_cumulative_value(1000);
    assert_eq!(
        server.write(Chr::ControlPoint, &request, at(WATCH), now),
        Ok(())
    );
    let effects = server.take();
    assert!(effects.contains(&Effect::Indicate {
        device: WATCH.to_owned(),
        value: vec![0x10, 0x01, 0x01],
    }));
    // The total goes on from the value set: 100 sent, then 150 is 1050.
    assert_eq!(
        server.with_offset(&[0x02, 0, 0, 0, 150, 0, 0, 0]),
        [0x02, 0, 0, 0, 0x1A, 0x04, 0, 0]
    );
}

#[test]
fn control_point_errors_come_first() {
    let now = Instant::now();
    let set = [0x01, 0, 0, 0, 0];
    let mut server = ready_for_control();
    assert_eq!(
        server.write(Chr::Feature, &set, at(WATCH), now),
        Err(AttError::NotPermitted)
    );
    for (kind, prepared, offset) in [
        (WriteKind::Reliable, false, 0),
        (WriteKind::Request, true, 0),
        (WriteKind::Request, false, 1),
    ] {
        let mut request = at(WATCH);
        request.kind = kind;
        request.prepared = prepared;
        request.offset = offset;
        assert_eq!(
            server.write(Chr::ControlPoint, &set, request, now),
            Err(AttError::NotSupported)
        );
    }
    assert_eq!(
        server.write(Chr::ControlPoint, &[], at(WATCH), now),
        Err(AttError::InvalidValueLength)
    );
    // Indications off: 0x81.
    let mut off = started();
    assert_eq!(
        off.write(Chr::ControlPoint, &set, at(WATCH), now),
        Err(AttError::Application(0x81))
    );
    assert!(
        off.take()
            .iter()
            .all(|e| !matches!(e, Effect::Indicate { .. }))
    );
}

#[test]
fn a_second_request_waits_for_the_confirmation() {
    let now = Instant::now();
    let set = [0x01, 0, 0, 0, 0];
    let mut server = ready_for_control();
    assert_eq!(
        server.write(Chr::ControlPoint, &set, at(WATCH), now),
        Ok(())
    );
    assert_eq!(
        server.write(Chr::ControlPoint, &set, at(WATCH), now),
        Err(AttError::Application(0x80))
    );
    server.answer_done(true);
    assert_eq!(
        server.write(Chr::ControlPoint, &set, at(WATCH), now),
        Ok(())
    );
}

#[test]
fn an_unconfirmed_answer_blocks_for_the_att_timeout_only() {
    let now = Instant::now();
    let set = [0x01, 0, 0, 0, 0];
    let mut server = ready_for_control();
    assert_eq!(
        server.write(Chr::ControlPoint, &set, at(WATCH), now),
        Ok(())
    );
    let just_before = now + ANSWER_TIMEOUT - Duration::from_nanos(1);
    assert_eq!(
        server.write(Chr::ControlPoint, &set, at(WATCH), just_before),
        Err(AttError::Application(0x80))
    );
    assert_eq!(
        server.write(Chr::ControlPoint, &set, at(WATCH), now + ANSWER_TIMEOUT),
        Ok(())
    );
}

#[test]
fn malformed_requests_get_their_response_value() {
    let now = Instant::now();
    let cases: [(&[u8], u8, u8); 7] = [
        // Truncated Set Cumulative Value: Invalid Parameter.
        (&[0x01], 0x01, 0x03),
        (&[0x01, 0xFF], 0x01, 0x03),
        (&[0x01, 0xFF, 0xFF, 0xFF], 0x01, 0x03),
        // Other procedures, with or without their parameter: Op Code not supported.
        (&[0x02], 0x02, 0x02),
        (&[0x03], 0x03, 0x02),
        (&[0x04], 0x04, 0x02),
        (&[0x10, 0x01, 0x01], 0x10, 0x02),
    ];
    for (value, op, result) in cases {
        let mut server = ready_for_control();
        assert_eq!(
            server.write(Chr::ControlPoint, value, at(WATCH), now),
            Ok(())
        );
        let effects = server.take();
        assert!(
            effects.contains(&Effect::Indicate {
                device: WATCH.to_owned(),
                value: vec![0x10, op, result],
            }),
            "{value:02X?}"
        );
    }
}

#[test]
fn a_longer_set_cumulative_value_ignores_the_tail() {
    let mut server = ready_for_control();
    let value = [0x01, 0x10, 0, 0, 0, 0xEE, 0xEE];
    assert_eq!(
        server.write(Chr::ControlPoint, &value, at(WATCH), Instant::now()),
        Ok(())
    );
    assert_eq!(
        server.with_offset(&[0x02, 0, 0, 0, 0, 0, 0, 0]),
        [0x02, 0, 0, 0, 0x10, 0, 0, 0]
    );
}

#[test]
fn the_shifted_total_is_held_inside_uint32() {
    let now = Instant::now();
    // Set to the top, then a larger total: held at u32::MAX, no rollover.
    let mut server = ready_for_control();
    let top = set_cumulative_value(u32::MAX);
    assert_eq!(
        server.write(Chr::ControlPoint, &top, at(WATCH), now),
        Ok(())
    );
    assert_eq!(
        server.with_offset(&[0x02, 0, 0, 0, 5, 0, 0, 0]),
        [0x02, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]
    );
    // Set to 0 after a large total, then a smaller one: held at 0.
    let mut server = ready_for_control();
    server.send(&[0x02, 0, 0, 0, 0, 0, 0, 0x10], now);
    let zero = set_cumulative_value(0);
    assert_eq!(
        server.write(Chr::ControlPoint, &zero, at(WATCH), now),
        Ok(())
    );
    assert_eq!(
        server.with_offset(&[0x02, 0, 0, 0, 0, 0, 0, 0x01]),
        [0x02, 0, 0, 0, 0, 0, 0, 0]
    );
}

#[test]
fn values_without_a_whole_total_pass_unchanged() {
    let mut server = ready_for_control();
    let set = set_cumulative_value(500);
    assert_eq!(
        server.write(Chr::ControlPoint, &set, at(WATCH), Instant::now()),
        Ok(())
    );
    let unchanged: [&[u8]; 4] = [
        &[],
        &[0x00, 1, 0, 0],
        &[0x02, 0, 0, 0, 1, 0, 0],
        &[0x03, 0, 0, 0, 0, 0, 1, 0, 0],
    ];
    for value in unchanged {
        assert_eq!(server.with_offset(value), value);
    }
    // With a stride length the total sits two octets later.
    assert_eq!(
        server.with_offset(&[0x03, 0, 0, 0, 9, 9, 0, 0, 0, 0]),
        [0x03, 0, 0, 0, 9, 9, 0xF4, 0x01, 0, 0]
    );
}

// --- measurements ----------------------------------------------------------------------------

#[test]
fn measurements_go_out_only_while_subscribed() {
    let mut server = started();
    let now = Instant::now();
    let value = [0x02, 1, 2, 0, 3, 0, 0, 0];
    server.send(&value, now);
    assert!(server.take().is_empty());
    server
        .subscription(Chr::Measurement, ANY_DEVICE, true)
        .expect("notifies");
    server.take();
    server.send(&value, now);
    let effects = server.take();
    assert!(effects.contains(&Effect::Notify(value.to_vec())));
    assert_eq!(notes(&effects), ["first measurement notified"]);
    server.send(&value, now + COUNT_EVERY - Duration::from_millis(1));
    assert!(notes(&server.take()).is_empty());
    server.send(&value, now + COUNT_EVERY);
    assert_eq!(
        notes(&server.take()),
        ["3 measurements notified in 30 s (subscribed)"]
    );
}

// --- notes -----------------------------------------------------------------------------------

#[test]
fn notes_never_hold_a_device_path_or_address() {
    let mut server = started();
    let now = Instant::now();
    server.device_connected(WATCH, true);
    let mut request = at(WATCH);
    request.mtu = Some(247);
    let _ = server.read(Chr::Feature, request);
    server
        .subscription(Chr::ControlPoint, WATCH, true)
        .expect("indicates");
    let _ = server.write(Chr::ControlPoint, &[0x01, 0, 0, 0, 0], at(WATCH), now);
    let _ = server.read(Chr::Feature, at(OTHER));
    let _ = server.read(Chr::Feature, at(THIRD));
    server.device_connected(WATCH, false);
    let all = notes(&server.take());
    assert!(all.iter().any(|n| n == "device 1 MTU 247"));
    assert!(all.iter().any(|n| n == "device 1 subscribed to 0x2A55"));
    for note in &all {
        assert!(!note.contains("dev_"), "{note}");
        assert!(!note.contains("AA"), "{note}");
        assert!(!note.contains("/org/bluez"), "{note}");
    }
}

#[test]
fn notes_end_at_the_budget_of_a_start() {
    let mut server = started();
    for i in 0..MAX_NOTES_PER_START + 10 {
        server.note(&format!("n{i}"));
    }
    let all = notes(&server.take());
    let budget = usize::try_from(MAX_NOTES_PER_START).expect("fits");
    // `started()` used one note already.
    assert_eq!(all.len(), budget - 1);
    assert!(
        all.last()
            .expect("notes")
            .ends_with("(further notes dropped until the next start)")
    );
    server.begin();
    server.note("fresh");
    assert_eq!(notes(&server.take()), ["fresh"]);
}

#[test]
fn tags_run_out_after_the_limit() {
    let mut server = started();
    for i in 0..=MAX_TAGS {
        server.device_connected(&format!("/org/bluez/hci0/dev_{i}"), true);
    }
    let all = notes(&server.take());
    assert_eq!(all.first().map(String::as_str), Some("device 1 connected"));
    assert_eq!(all.last().map(String::as_str), Some("device ? connected"));
}

#[test]
fn written_values_are_shown_short() {
    assert_eq!(hex(&[]), "none");
    assert_eq!(hex(&[0x01, 0xAB]), "01 AB");
    assert_eq!(hex(&[0; 8]), "00 00 00 00 00 00 00 00");
    assert_eq!(hex(&[0; 9]), "00 00 00 00 00 00 00 00 … (9 bytes)");
}

// --- errors ----------------------------------------------------------------------------------

#[test]
fn dbus_errors_become_states() {
    use PeripheralState::{Failed, Unavailable};
    let un = |s: &str| Unavailable(s.to_owned());
    let cases = [
        (
            Step::Connect,
            "org.freedesktop.DBus.Error.FileNotFound",
            un(errors::NO_SYSTEM_BUS),
        ),
        (
            Step::Objects,
            "org.freedesktop.DBus.Error.ServiceUnknown",
            un(errors::NO_BLUETOOTHD),
        ),
        (
            Step::Application,
            "org.freedesktop.DBus.Error.NameHasNoOwner",
            un(errors::NO_BLUETOOTHD),
        ),
        (
            Step::Application,
            "org.freedesktop.DBus.Error.AccessDenied",
            Failed(errors::ACCESS_DENIED.to_owned()),
        ),
        (
            Step::Application,
            "org.freedesktop.DBus.Error.NoReply",
            Failed(errors::NO_ANSWER.to_owned()),
        ),
        (
            Step::Application,
            "org.freedesktop.DBus.Error.UnknownObject",
            un(errors::NO_ADAPTER),
        ),
        (
            Step::Advertisement,
            "org.freedesktop.DBus.Error.UnknownMethod",
            un(errors::CANNOT_ADVERTISE),
        ),
        (
            Step::Advertisement,
            "org.bluez.Error.NotPermitted",
            un(errors::NO_ADVERTISING_SLOT),
        ),
        (
            Step::Advertisement,
            "org.bluez.Error.Failed",
            un(errors::ADVERTISING_REFUSED),
        ),
        (
            Step::Advertisement,
            "org.bluez.Error.InvalidLength",
            un(errors::ADVERTISING_REFUSED),
        ),
        (
            Step::Advertisement,
            "org.bluez.Error.NotReady",
            un(errors::BLUETOOTH_OFF),
        ),
        (
            Step::Application,
            "org.bluez.Error.AlreadyExists",
            Failed("registering the application failed (AlreadyExists)".to_owned()),
        ),
        (
            Step::Advertisement,
            "org.bluez.Error.InvalidArguments",
            Failed("registering the advertisement failed (InvalidArguments)".to_owned()),
        ),
    ];
    for (step, name, state) in cases {
        assert_eq!(state_for(step, name), state, "{step:?} {name}");
    }
}

#[test]
fn error_names_are_cleaned() {
    assert_eq!(
        clean_name("org.bluez.Error.Failed"),
        "org.bluez.Error.Failed"
    );
    assert_eq!(clean_name(""), "unknown");
    assert_eq!(clean_name("/org/bluez/hci0 AA:BB"), "orgbluezhci0AABB");
    assert_eq!(clean_name(&"x".repeat(200)).len(), 80);
    assert_eq!(
        state_for(Step::Watch, ""),
        PeripheralState::Failed("watching Bluetooth failed (unknown)".to_owned())
    );
}

#[test]
fn answers_become_the_errors_bluez_maps_to_att() {
    assert_eq!(
        AttError::Application(0x81).dbus(),
        ("org.bluez.Error.Failed", "0x81".to_owned())
    );
    assert_eq!(
        AttError::Application(0x80).dbus(),
        ("org.bluez.Error.Failed", "0x80".to_owned())
    );
    assert_eq!(
        AttError::NotPermitted.dbus().0,
        "org.bluez.Error.NotPermitted"
    );
    assert_eq!(
        AttError::NotSupported.dbus().0,
        "org.bluez.Error.NotSupported"
    );
    assert_eq!(
        AttError::InvalidValueLength.dbus().0,
        "org.bluez.Error.InvalidValueLength"
    );
    assert_eq!(
        AttError::InvalidOffset.dbus().0,
        "org.bluez.Error.InvalidOffset"
    );
}

#[test]
fn answers_carry_the_att_codes() {
    assert_eq!(AttError::NotPermitted.code(false), 0x02);
    assert_eq!(AttError::NotPermitted.code(true), 0x03);
    assert_eq!(AttError::NotSupported.code(true), 0x06);
    assert_eq!(AttError::InvalidOffset.code(false), 0x07);
    assert_eq!(AttError::InvalidValueLength.code(true), 0x0D);
    assert_eq!(AttError::Application(0x80).code(true), 0x80);
    assert_eq!(AttError::Application(0x81).code(true), 0x81);
}

#[test]
fn windows_errors_become_states() {
    use PeripheralState::{Failed, Unavailable};
    let un = |s: &str| Unavailable(s.to_owned());
    let cases = [
        (Step::Application, 1, un(errors::BLUETOOTH_OFF)),
        (Step::Application, 2, un(errors::IN_USE)),
        (Step::Application, 5, Failed(errors::BLOCKED.to_owned())),
        (Step::Application, 6, un(errors::CANNOT_ACT_AS_SENSOR)),
        (Step::Advertisement, 9, un(errors::CANNOT_ACT_AS_SENSOR)),
        (Step::Application, 7, un(errors::ACCESS_OFF)),
        (Step::Advertisement, 8, un(errors::ACCESS_OFF)),
        (Step::Advertisement, 0, un(errors::ADVERTISING_REFUSED)),
        (
            Step::Application,
            4,
            Failed("registering the application failed (Bluetooth error 4)".to_owned()),
        ),
        (
            Step::Application,
            0,
            Failed("registering the application failed (Bluetooth error 0)".to_owned()),
        ),
        (
            Step::Advertisement,
            -1,
            Failed("registering the advertisement failed (Bluetooth error -1)".to_owned()),
        ),
    ];
    for (step, code, state) in cases {
        assert_eq!(
            errors::state_for_bluetooth_error(step, code),
            state,
            "{step:?} {code}"
        );
    }
    let hresult = |v: u32| i32::from_ne_bytes(v.to_ne_bytes());
    assert_eq!(
        errors::state_for_hresult(Step::Objects, hresult(0x8007_0005)),
        Failed(errors::ACCESS_DENIED.to_owned())
    );
    assert_eq!(
        errors::state_for_hresult(Step::Objects, hresult(0x8007_10DF)),
        un(errors::BLUETOOTH_OFF)
    );
    assert_eq!(
        errors::state_for_hresult(Step::Application, hresult(0x8000_4005)),
        Failed("registering the application failed (0x80004005)".to_owned())
    );
}

#[test]
fn the_registration_note_lists_the_services_and_the_name() {
    let mut server = Server::new(config());
    server.begin();
    server.application_registered(&Service::ALL);
    server.application_registered(&[Service::Rsc]);
    server.advertising_started(None);
    assert_eq!(
        notes(&server.take()),
        [
            "application registered (services 0x1814, 0x180A)",
            "application registered (services 0x1814)",
            "advertisement registered (service 0x1814, local name the computer's name)",
        ]
    );
}

#[test]
fn per_device_subscriptions_count_per_device() {
    let mut server = started();
    let now = Instant::now();
    server
        .subscription(Chr::ControlPoint, WATCH, true)
        .expect("indicates");
    let _ = server.read(Chr::Feature, at(OTHER));
    // The other device did not enable indications: 0x81 for it, success for the watch.
    assert_eq!(
        server.write(Chr::ControlPoint, &[0x01, 0, 0, 0, 0], at(OTHER), now),
        Err(AttError::Application(0x81))
    );
    assert_eq!(
        server.write(Chr::ControlPoint, &[0x01, 0, 0, 0, 0], at(WATCH), now),
        Ok(())
    );
    // A device that leaves takes its subscriptions along.
    server
        .subscription(Chr::Measurement, WATCH, true)
        .expect("notifies");
    server.device_connected(WATCH, false);
    assert!(!server.notifying(Chr::Measurement));
    assert!(!server.notifying(Chr::ControlPoint));
}

// --- adapter ---------------------------------------------------------------------------------

fn facts(path: &str, powered: bool, gatt: bool, advertising: bool) -> AdapterFacts {
    AdapterFacts {
        path: path.to_owned(),
        powered,
        gatt,
        advertising,
    }
}

#[test]
fn the_adapter_is_the_first_powered_one_that_can_advertise() {
    let un = |s: &str| Err(PeripheralState::Unavailable(s.to_owned()));
    assert_eq!(choose(&[]), un(errors::NO_ADAPTER));
    assert_eq!(
        choose(&[facts("/org/bluez/hci0", false, true, true)]),
        un(errors::BLUETOOTH_OFF)
    );
    assert_eq!(
        choose(&[facts("/org/bluez/hci0", true, true, false)]),
        un(errors::CANNOT_ADVERTISE)
    );
    let list = [
        facts("/org/bluez/hci2", true, true, true),
        facts("/org/bluez/hci0", false, true, true),
        facts("/org/bluez/hci1", true, true, true),
    ];
    assert_eq!(choose(&list).map(AdapterFacts::label), Ok("hci1"));
}

// --- safety ----------------------------------------------------------------------------------

/// Safety tripwire: the peripheral's code holds nothing that could reach the treadmill: not
/// its link, not its control point, not the belt controller.
#[test]
fn the_peripheral_only_sends_out() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("peripheral");
    // Split so that this file does not hold them either.
    let forbidden = [
        ["fennecpace_", "ftms"].concat(),
        ["fennecpace_", "core"].concat(),
        ["Trans", "port"].concat(),
        ["Belt", "Controller"].concat(),
        ["Link", "Gate"].concat(),
        ["2AD", "9"].concat(),
        ["2ad", "9"].concat(),
        ["fe", "ed("].concat(),
        ["bel", "t."].concat(),
    ];
    let mut files = Vec::new();
    let mut pending = vec![dir];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("readable") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }
    assert!(files.len() >= 6, "{files:?}");
    for path in &files {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("{} unreadable: {e}", path.display()));
        for word in &forbidden {
            assert!(!text.contains(word), "{} holds {word:?}", path.display());
        }
    }
}
