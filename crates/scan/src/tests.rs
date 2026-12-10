//! The generic inspection against the simulator and the scripted fake, on a paused tokio clock:
//! a 20 s listen or a 5 s timeout takes no real time.
#![expect(
    clippy::indexing_slicing,
    reason = "tests index JSON values; a missing key reads as null and fails the assertion"
)]

use std::sync::Arc;
use std::time::Duration;

use fennecpace_ble::GattTable;
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use fennecpace_ftms::uuid::{self, expand};
use fennecpace_sim::{FakeTreadmill, SimConfig, SimulatedTreadmill};
use serde_json::Value;

use crate::abort::Abort;
use crate::args::Args;
use crate::control::ControlConsent;
use crate::inspect::{InspectOptions, Inspection, inspect};
use crate::report::ControlStep;
use crate::sim::{self, Profile, SimTransport};
use crate::{new_report, run_simulated};

const CP: u128 = expand(uuid::FITNESS_MACHINE_CONTROL_POINT);
const TD: u128 = expand(uuid::TREADMILL_DATA);

fn args(listen_secs: u64, control: bool, profile: Profile) -> Args {
    Args {
        listen: Duration::from_secs(listen_secs),
        control,
        simulate: Some(profile),
        ..Args::default()
    }
}

fn consent(on: bool) -> Option<ControlConsent> {
    on.then(ControlConsent::granted_for_test)
}

fn step<'a>(steps: &'a [ControlStep], action: &str) -> Option<&'a ControlStep> {
    steps.iter().find(|s| s.action == action)
}

/// Inspects a simulator built from `config`, with control.
async fn inspect_config(
    config: SimConfig,
    wrap: Wrap,
) -> (Inspection, Arc<SimulatedTreadmill>, Vec<Event>) {
    let sim = Arc::new(SimulatedTreadmill::new(config));
    let gatt = sim::gatt_table(&config);
    let mut t = Logged {
        inner: SimTransport::connect(Arc::clone(&sim)),
        mute: wrap,
        log: Vec::new(),
    };
    let i = inspect(
        &mut t,
        &gatt,
        &InspectOptions {
            listen: Duration::from_secs(2),
            ..InspectOptions::default()
        },
        consent(true),
        &mut Abort::never(),
    )
    .await;
    (i, sim, t.log)
}

/// What the logging wrapper saw: writes and control point indications, by op code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Write(u8),
    Indication(u8),
}

/// Which control point indications the wrapper swallows, by the op code they answer.
#[derive(Debug, Clone, Copy)]
enum Wrap {
    None,
    Mute(u8),
}

struct Logged<T> {
    inner: T,
    mute: Wrap,
    log: Vec<Event>,
}

impl<T: Transport + Send> Transport for Logged<T> {
    async fn read(&mut self, c: u128) -> Result<Vec<u8>, TransportError> {
        self.inner.read(c).await
    }

    async fn write(&mut self, c: u128, value: &[u8]) -> Result<(), TransportError> {
        if c == CP {
            self.log
                .push(Event::Write(value.first().copied().unwrap_or(0xFF)));
        }
        self.inner.write(c, value).await
    }

    async fn subscribe(&mut self, c: u128) -> Result<(), TransportError> {
        self.inner.subscribe(c).await
    }

    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        loop {
            let n = self.inner.next_notification().await?;
            if n.characteristic == CP {
                let op = n.value.get(1).copied().unwrap_or(0xFF);
                if matches!(self.mute, Wrap::Mute(m) if m == op) {
                    continue;
                }
                self.log.push(Event::Indication(op));
            }
            return Ok(n);
        }
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        self.inner.disconnect().await
    }
}

// --- read-only, every profile ----------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn read_only_every_profile() {
    for profile in Profile::ALL {
        let (report, sim) = run_simulated(
            &args(20, false, profile),
            profile,
            None,
            &mut Abort::never(),
        )
        .await;
        let name = profile.name();
        assert_eq!(report.mode, "read_only", "{name}");
        assert!(report.control.is_none(), "{name}");
        assert_eq!(report.classification.outcome, "undetermined", "{name}");
        assert!(
            report.classification.summary.contains("read-only"),
            "{name}"
        );
        assert!(report.errors.is_empty(), "{name}: {:?}", report.errors);
        assert!(
            !sim.state().control_granted,
            "{name}: read-only never requests control"
        );
        assert_eq!(
            report.ftms.control_point_present,
            profile != Profile::DataOnly,
            "{name}"
        );
        let feature = report
            .ftms
            .feature
            .as_ref()
            .and_then(|f| f.decoded.as_ref());
        assert!(feature.is_some(), "{name}");
        let speed = report
            .ftms
            .speed_range
            .as_ref()
            .and_then(|f| f.decoded.clone());
        assert_eq!(
            speed.map(|v| v["minimum_raw"].clone()),
            Some(Value::from(100)),
            "{name}"
        );
        // Treadmill Data once per virtual second for 20 s.
        let data: Vec<_> = report
            .notifications
            .iter()
            .filter(|p| p.characteristic.name == Some("treadmill_data"))
            .collect();
        assert!(
            (19..=21).contains(&data.len()),
            "{name}: {} packets",
            data.len()
        );
        assert!(
            data.iter()
                .all(|p| p.decoded.is_some() && !p.raw_hex.is_empty())
        );
        assert!(data.iter().all(|p| {
            p.treadmill_data
                .as_ref()
                .is_some_and(|c| c.length_matches_flags == Some(true))
        }));
        assert_eq!(report.listen.treadmill_data_length_mismatches, 0);
        assert_eq!(report.listen.ended_by, "duration");
        assert!(report.listen.listened_ms >= 20_000);
        // Read-only: control point never subscribed.
        assert!(
            report
                .listen
                .subscriptions
                .iter()
                .all(|s| s.characteristic.name != Some("fitness_machine_control_point"))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn read_only_never_writes() {
    let mut fake = FakeTreadmill::new();
    let config = SimConfig::full_control();
    fake.set_value(expand(uuid::FITNESS_MACHINE_FEATURE), vec![0; 8]);
    fake.set_value(
        expand(uuid::SUPPORTED_SPEED_RANGE),
        config.speed_range.encode().to_vec(),
    );
    fake.set_value(
        expand(uuid::SUPPORTED_INCLINATION_RANGE),
        config.inclination_range.encode().to_vec(),
    );
    fake.set_value(TD, Vec::new());
    fake.set_value(expand(uuid::FITNESS_MACHINE_STATUS), Vec::new());
    fake.set_value(CP, Vec::new());
    let gatt = sim::gatt_table(&config);
    let i = inspect(
        &mut fake,
        &gatt,
        &InspectOptions::default(),
        None,
        &mut Abort::never(),
    )
    .await;
    assert!(fake.writes().is_empty());
    assert!(i.control.is_none());
}

// --- control, every profile -------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn control_full_control_is_a() {
    let (report, sim) = run_simulated(
        &args(1, true, Profile::FullControl),
        Profile::FullControl,
        consent(true),
        &mut Abort::never(),
    )
    .await;
    assert_eq!(report.classification.outcome, "A");
    let Some(control) = &report.control else {
        unreachable!("control ran")
    };
    assert_eq!(control.stopped_early, None);
    let actions: Vec<_> = control.steps.iter().map(|s| s.action).collect();
    assert_eq!(
        actions,
        [
            "subscribe_control_point",
            "request_control",
            "set_target_speed",
            "set_target_inclination"
        ]
    );
    let hex: Vec<_> = control
        .steps
        .iter()
        .filter_map(|s| s.request_hex.as_deref())
        .collect();
    assert_eq!(hex, ["00", "022c01", "030a00"]);
    let results: Vec<_> = control
        .steps
        .iter()
        .filter_map(|s| s.response.as_ref())
        .map(|r| r.raw_hex.as_str())
        .collect();
    assert_eq!(results, ["800001", "800201", "800301"]);
    let state = sim.state();
    assert_eq!(state.target_speed, 300);
    assert_eq!(state.target_incline, 10);
    // Never started: the tool sends no Start.
    assert_eq!(state.belt, fennecpace_sim::BeltState::Stopped);
}

#[tokio::test(start_paused = true)]
async fn control_incline_only_is_b() {
    let (report, sim) = run_simulated(
        &args(1, true, Profile::InclineOnly),
        Profile::InclineOnly,
        consent(true),
        &mut Abort::never(),
    )
    .await;
    assert_eq!(report.classification.outcome, "B");
    let steps = report.control.map(|c| c.steps).unwrap_or_default();
    let speed = step(&steps, "set_target_speed").and_then(|s| s.response.clone());
    assert_eq!(speed.and_then(|r| r.result), Some("op_code_not_supported"));
    assert_eq!(sim.state().target_speed, 0);
    assert_eq!(sim.state().target_incline, 10);
}

#[tokio::test(start_paused = true)]
async fn control_data_only_is_c_and_writes_nothing() {
    let (report, sim) = run_simulated(
        &args(1, true, Profile::DataOnly),
        Profile::DataOnly,
        consent(true),
        &mut Abort::never(),
    )
    .await;
    assert_eq!(report.classification.outcome, "C");
    let Some(control) = &report.control else {
        unreachable!("control section present")
    };
    assert!(control.steps.is_empty());
    assert!(control.stopped_early.is_some());
    assert!(!sim.state().control_granted);
}

// --- range rules and pacing ----------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn speed_above_maximum_is_lowered() {
    let config = SimConfig {
        speed_range: SpeedRange::new(50, 250, 10).unwrap_or(SimConfig::full_control().speed_range),
        ..SimConfig::full_control()
    };
    let (i, sim, _) = inspect_config(config, Wrap::None).await;
    let steps = i.control.map(|c| c.steps).unwrap_or_default();
    let speed = step(&steps, "set_target_speed");
    assert_eq!(speed.and_then(|s| s.request_hex.as_deref()), Some("02fa00"));
    assert_eq!(
        speed
            .and_then(|s| s.target.as_ref())
            .map(|t| t["rule"].clone()),
        Some(Value::from("lowered_to_maximum"))
    );
    assert_eq!(sim.state().target_speed, 250);
}

#[tokio::test(start_paused = true)]
async fn range_with_min_equal_max() {
    let config = SimConfig {
        speed_range: SpeedRange::new(200, 200, 10).unwrap_or(SimConfig::full_control().speed_range),
        inclination_range: InclinationRange::new(5, 5, 5)
            .unwrap_or(SimConfig::full_control().inclination_range),
        ..SimConfig::full_control()
    };
    let (i, sim, _) = inspect_config(config, Wrap::None).await;
    assert_eq!(i.classification.outcome, "A");
    assert_eq!(sim.state().target_speed, 200);
    assert_eq!(sim.state().target_incline, 5);
}

#[tokio::test(start_paused = true)]
async fn minimum_above_probe_value_sends_nothing_for_that_target() {
    let config = SimConfig {
        speed_range: SpeedRange::new(400, 2000, 10)
            .unwrap_or(SimConfig::full_control().speed_range),
        ..SimConfig::full_control()
    };
    let (i, sim, log) = inspect_config(config, Wrap::None).await;
    let steps = i.control.map(|c| c.steps).unwrap_or_default();
    let speed = step(&steps, "set_target_speed");
    assert!(speed.is_some_and(|s| !s.sent && s.skipped_reason.is_some()));
    assert!(!log.contains(&Event::Write(0x02)));
    assert_eq!(sim.state().target_speed, 0);
    assert_eq!(sim.state().target_incline, 10);
    assert_eq!(i.classification.outcome, "undetermined");
}

#[tokio::test(start_paused = true)]
async fn one_command_at_a_time() {
    let (_, _, log) = inspect_config(SimConfig::full_control(), Wrap::None).await;
    assert_eq!(
        log,
        [
            Event::Write(0x00),
            Event::Indication(0x00),
            Event::Write(0x02),
            Event::Indication(0x02),
            Event::Write(0x03),
            Event::Indication(0x03),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn speed_timeout_is_recorded_not_retried() {
    let (i, _, log) = inspect_config(SimConfig::full_control(), Wrap::Mute(0x02)).await;
    assert_eq!(log.iter().filter(|e| **e == Event::Write(0x02)).count(), 1);
    let steps = i.control.map(|c| c.steps).unwrap_or_default();
    let speed = step(&steps, "set_target_speed");
    let incline = step(&steps, "set_target_inclination");
    assert!(speed.is_some_and(|s| s.timed_out && s.response.is_none()));
    let gap = incline
        .and_then(|s| s.t_sent_ms)
        .zip(speed.and_then(|s| s.t_sent_ms))
        .map(|(b, a)| b - a);
    assert!(gap.is_some_and(|g| g >= 5000), "{gap:?}");
    assert!(incline.is_some_and(|s| s.response.is_some()));
    assert_eq!(i.classification.outcome, "undetermined");
}

#[tokio::test(start_paused = true)]
async fn request_control_timeout_stops_the_sequence() {
    let (i, sim, log) = inspect_config(SimConfig::full_control(), Wrap::Mute(0x00)).await;
    assert_eq!(log, [Event::Write(0x00)]);
    let control = i.control.as_ref();
    assert!(control.is_some_and(|c| c.stopped_early.is_some()));
    assert_eq!(sim.state().target_speed, 0);
    assert_eq!(i.classification.outcome, "undetermined");
}

#[tokio::test(start_paused = true)]
async fn abort_before_control_writes_nothing() {
    let config = SimConfig::full_control();
    let sim = Arc::new(SimulatedTreadmill::new(config));
    let mut t = Logged {
        inner: SimTransport::connect(Arc::clone(&sim)),
        mute: Wrap::None,
        log: Vec::new(),
    };
    let (handle, mut abort) = Abort::new();
    handle.abort();
    let i = inspect(
        &mut t,
        &sim::gatt_table(&config),
        &InspectOptions::default(),
        consent(true),
        &mut abort,
    )
    .await;
    assert!(t.log.is_empty());
    assert_eq!(i.listen.ended_by, "interrupted");
    assert!(
        i.control
            .is_some_and(|c| c.steps.is_empty() && c.stopped_early.is_some())
    );
}

// --- limits -----------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn zero_length_listen_records_nothing() {
    let (report, _) = run_simulated(
        &args(0, false, Profile::FullControl),
        Profile::FullControl,
        None,
        &mut Abort::never(),
    )
    .await;
    assert_eq!(report.listen.listened_ms, 0);
    assert_eq!(report.listen.ended_by, "duration");
    assert!(report.notifications.is_empty());
    assert!(report.listen.subscriptions.iter().all(|s| s.ok));
}

#[tokio::test(start_paused = true)]
async fn empty_and_oversized_values_are_kept_with_errors() {
    let mut fake = FakeTreadmill::new();
    fake.set_value(expand(uuid::FITNESS_MACHINE_FEATURE), Vec::new());
    fake.set_value(expand(uuid::SUPPORTED_SPEED_RANGE), vec![0x11; 600]);
    fake.set_value(expand(uuid::SUPPORTED_INCLINATION_RANGE), vec![0; 6]);
    fake.set_value(TD, Vec::new());
    fake.set_value(expand(uuid::FITNESS_MACHINE_STATUS), Vec::new());
    for value in [
        Vec::new(),
        vec![0x00],
        vec![0x00, 0x00, 0x2C],
        vec![0x00; 600],
    ] {
        fake.push_notification(Notification {
            characteristic: TD,
            value,
        });
    }
    let gatt: GattTable = sim::gatt_table(&SimConfig::data_only());
    let i = inspect(
        &mut fake,
        &gatt,
        &InspectOptions::default(),
        None,
        &mut Abort::never(),
    )
    .await;
    let feature = i.ftms.feature.as_ref();
    assert_eq!(feature.and_then(|f| f.raw_hex.as_deref()), Some(""));
    assert!(feature.is_some_and(|f| f.decoded.is_none() && f.decode_error.is_some()));
    let speed = i.ftms.speed_range.as_ref();
    assert_eq!(speed.and_then(|f| f.length), Some(600));
    assert_eq!(
        speed.and_then(|f| f.raw_hex.as_ref()).map(String::len),
        Some(1200)
    );
    assert!(speed.is_some_and(|f| f.decode_error.is_some()));
    // All-zero inclination range has a zero increment: rejected by the codec.
    let incline = i.ftms.inclination_range.as_ref();
    assert!(incline.is_some_and(|f| f.decode_error.is_some()));
    assert_eq!(i.notifications.len(), 4);
    assert!(i.notifications.iter().all(|p| p.decode_error.is_some()));
    // 3 and 600 octets with flags 0x0000 (expected 4) mismatch; 0 and 1 octet have no flags.
    assert_eq!(i.listen.treadmill_data_length_mismatches, 2);
    assert_eq!(i.notifications[3].raw_hex.len(), 1200);
}

#[tokio::test(start_paused = true)]
async fn link_already_dropped_is_recorded() {
    let config = SimConfig::full_control();
    let sim = Arc::new(SimulatedTreadmill::new(config));
    let mut t = SimTransport::connect(Arc::clone(&sim));
    sim.drop_link();
    let i = inspect(
        &mut t,
        &sim::gatt_table(&config),
        &InspectOptions::default(),
        consent(true),
        &mut Abort::never(),
    )
    .await;
    assert_eq!(i.reads.len(), 1, "reading stops at the first Disconnected");
    assert!(!i.errors.is_empty());
    assert_eq!(i.listen.ended_by, "not_run");
    assert!(i.control.is_some_and(|c| c.steps.is_empty()));
}

// --- serialisation ----------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn report_serialises_with_hex_and_every_field() {
    let (report, _) = run_simulated(
        &args(3, true, Profile::InclineOnly),
        Profile::InclineOnly,
        consent(true),
        &mut Abort::never(),
    )
    .await;
    let text = serde_json::to_string_pretty(&report).unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    assert_eq!(v["report_version"], 1);
    for key in [
        "tool",
        "os",
        "source",
        "simulator_profile",
        "mode",
        "started_at_utc",
        "finished_at_utc",
        "settings",
        "adapters",
        "scan",
        "selected_device",
        "gatt",
        "reads",
        "ftms",
        "listen",
        "notifications",
        "control",
        "classification",
        "errors",
    ] {
        assert!(v.get(key).is_some(), "missing {key}");
    }
    assert_eq!(
        v["ftms"]["feature"]["raw_hex"].as_str().map(str::len),
        Some(16)
    );
    assert!(v["ftms"]["speed_range"]["raw_hex"].is_string());
    assert!(v["ftms"]["speed_range"]["decoded"]["maximum_kmh"].is_number());
    let packet = &v["notifications"][0];
    assert!(packet["raw_hex"].is_string());
    assert!(packet["decoded"].is_object());
    assert_eq!(packet["uuid"], "00002acd-0000-1000-8000-00805f9b34fb");
    assert!(packet["treadmill_data"]["flags"].is_string());
    // Absent values are null, not missing.
    assert!(v["adapters"].as_array().is_some_and(Vec::is_empty));
    assert!(v["selected_device"]["rssi"].is_null());
    let reads = v["reads"].as_array().cloned().unwrap_or_default();
    assert!(
        reads
            .iter()
            .all(|r| r["raw_hex"].is_string() && r.get("error").is_some())
    );
    assert_eq!(v["classification"]["outcome"], "B");
}

#[test]
fn not_inspected_report_has_reason() {
    let report = new_report(&Args::default(), "2026-12-10T00:00:00Z".to_owned());
    assert_eq!(report.classification.outcome, "undetermined");
    assert_eq!(report.mode, "read_only");
    assert_eq!(report.source, "bluetooth");
}

#[tokio::test(start_paused = true)]
async fn summary_text_of_a_full_control_run() {
    let (report, _sim) = run_simulated(
        &args(1, true, Profile::FullControl),
        Profile::FullControl,
        consent(true),
        &mut Abort::never(),
    )
    .await;
    let shown = crate::summary::render(&report, Some("report.json"));
    assert_eq!(shown, GOLDEN_SUMMARY);
}

const GOLDEN_SUMMARY: &str = concat!(
    "fennecpace-scan ",
    env!("CARGO_PKG_VERSION"),
    " (simulator full-control, control)\n\
Devices seen: 1\n\
\x20 Simulated treadmill (full-control) 00:00:00:00:00:00    rssi  n/a  [FTMS]\n\
Inspected: Simulated treadmill (full-control) 00:00:00:00:00:00\n\
GATT: 1 services, 6 characteristics, 3 read\n\
Machine features: 0x0000100c (total_distance, inclination, elapsed_time)\n\
Target setting:   0x00000003 (speed_target_setting, inclination_target_setting)\n\
Speed range: 1.00 to 20.00 km/h, step 0.10\n\
Inclination range: 0.0 to 15.0 %, step 0.5\n\
Listened 1.0 s (ended by duration). Packets, all phases: fitness_machine_control_point 3, treadmill_data 1. Treadmill Data length mismatches: 0\n\
Control test:\n\
\x20 subscribe_control_point  ok\n\
\x20 request_control          00 -> 0x01 success (0 ms)\n\
\x20 set_target_speed         022c01 -> 0x01 success (0 ms)\n\
\x20 set_target_inclination   030a00 -> 0x01 success (0 ms)\n\
Outcome: A - full control: speed and incline targets accepted\n\
\x20 - Fitness Machine Feature claims: speed target setting yes, inclination target setting yes\n\
\x20 - control point (0x2ad9) present\n\
\x20 - request_control: result 0x01 success\n\
\x20 - set_target_speed: result 0x01 success\n\
\x20 - set_target_inclination: result 0x01 success\n\
Errors: none\n\
Report: report.json\n"
);
