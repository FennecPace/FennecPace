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
    // The 600 octets hold the speed that flags 0x0000 announce; the rest of them is ignored.
    assert!(
        i.notifications[..3]
            .iter()
            .all(|p| p.decode_error.is_some())
    );
    assert!(i.notifications[3].decode_error.is_none());
    assert_eq!(Facts::of(&i).unreadable_data, 3);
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
    // The Fitness Machine service is read first: its values decide the verdict.
    assert_eq!(
        i.reads[0].service,
        crate::names::uuid_text(expand(uuid::FITNESS_MACHINE_SERVICE))
    );
    assert!(!i.errors.is_empty());
    assert_eq!(i.listen.ended_by, "not_run");
    assert!(i.control.is_some_and(|c| c.steps.is_empty()));
    // A readable value the check never reached says so, not "no read property".
    let unread = [
        i.ftms.feature.as_ref(),
        i.ftms.speed_range.as_ref(),
        i.ftms.inclination_range.as_ref(),
    ];
    let reasons: Vec<&str> = unread
        .iter()
        .filter_map(|v| v.and_then(|v| v.read_error.as_deref()))
        .collect();
    assert_eq!(reasons.len(), 3);
    assert!(
        reasons
            .iter()
            .all(|r| !r.contains("no read property") && !r.is_empty()),
        "{reasons:?}"
    );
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
        "link_trace",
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

// --- the read-only entry point of the app, its facts and its verdict --------------------------

use crate::abort::Abort as AbortSignal;
use crate::inspect::{PACKET_LOG_LIMIT, PacketLog, Stage, inspect_read_only};
use crate::verdict::{Facts, Verdict, assess};

/// The read-only inspection of a simulator profile, with the stages it went through.
async fn check_profile(profile: Profile, options: InspectOptions) -> (Inspection, Vec<Stage>) {
    let config = profile.config();
    let sim = Arc::new(SimulatedTreadmill::new(config));
    let mut t = Logged {
        inner: SimTransport::connect(Arc::clone(&sim)),
        mute: Wrap::None,
        log: Vec::new(),
    };
    let mut stages = Vec::new();
    let i = inspect_read_only(
        &mut t,
        &sim::gatt_table(&config),
        &options,
        &mut AbortSignal::never(),
        &mut |stage| stages.push(stage),
    )
    .await;
    assert!(t.log.is_empty(), "the control point is never touched");
    assert!(i.control.is_none());
    (i, stages)
}

#[tokio::test(start_paused = true)]
async fn read_only_check_gives_a_verdict_per_profile() {
    for (profile, verdict) in [
        (Profile::FullControl, Verdict::ShouldWork),
        // Read-only: this machine claims speed targets; only a control test shows the refusal.
        (Profile::InclineOnly, Verdict::ShouldWork),
        (Profile::DataOnly, Verdict::DataOnly),
    ] {
        let (i, stages) = check_profile(profile, InspectOptions::default()).await;
        assert_eq!(
            stages,
            [Stage::Reading, Stage::Listening, Stage::Closing],
            "{}",
            profile.name()
        );
        let facts = Facts::of(&i);
        assert_eq!(assess(&facts).verdict, verdict, "{}", profile.name());
        assert_eq!(facts.speed_range, Some((100, 2000, 10)));
        assert_eq!(facts.incline_range, Some((0, 150, 5)));
        assert!((19..=21).contains(&facts.data_packets), "{facts:?}");
        assert!(
            facts.live_fields.iter().any(|f| f == "instantaneous_speed"),
            "{:?}",
            facts.live_fields
        );
        assert!(!facts.link_lost);
        assert_eq!(i.packets_dropped, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn empty_gatt_table_is_unknown_and_reads_nothing() {
    let mut fake = FakeTreadmill::new();
    let i = inspect_read_only(
        &mut fake,
        &GattTable::default(),
        &InspectOptions::default(),
        &mut AbortSignal::never(),
        &mut |_| {},
    )
    .await;
    assert!(i.reads.is_empty());
    assert!(i.listen.subscriptions.is_empty());
    let facts = Facts::of(&i);
    assert_eq!(facts.services, 0);
    assert_eq!(assess(&facts).verdict, Verdict::Unknown);
}

#[tokio::test(start_paused = true)]
async fn the_bond_management_service_is_not_read() {
    use fennecpace_ble::{GattCharacteristic, GattService, Properties};
    let feature = expand(0x2AA5);
    let mut gatt: GattTable = sim::gatt_table(&SimConfig::data_only());
    gatt.services.push(GattService {
        uuid: expand(0x181E),
        primary: true,
        characteristics: vec![GattCharacteristic {
            uuid: feature,
            properties: Properties::READ,
            descriptors: Vec::new(),
        }],
    });
    let mut fake = FakeTreadmill::new();
    fake.set_value(expand(uuid::FITNESS_MACHINE_FEATURE), vec![0; 8]);
    // It would answer: the report must still not hold its value.
    fake.set_value(feature, vec![0x01]);
    let i = inspect_read_only(
        &mut fake,
        &gatt,
        &InspectOptions::default(),
        &mut AbortSignal::never(),
        &mut |_| {},
    )
    .await;
    let entry = i
        .reads
        .iter()
        .find(|r| r.characteristic.short.as_deref() == Some("0x2aa5"));
    assert_eq!(
        entry.map(|r| (r.raw_hex.as_deref(), r.error.as_deref())),
        Some((None, Some(crate::inspect::NEEDS_PAIRING)))
    );
    // Left out on purpose: not one of the check's errors.
    assert!(i.errors.iter().all(|e| !e.step.contains("2aa5")));
    // The Fitness Machine values were read as before.
    assert!(i.ftms.feature.is_some_and(|f| f.raw_hex.is_some()));
}

#[tokio::test(start_paused = true)]
async fn table_without_the_fitness_machine_service_is_not_ftms() {
    use fennecpace_ble::{GattCharacteristic, GattService, Properties};
    let battery_level = expand(0x2A19);
    let gatt = GattTable {
        services: vec![GattService {
            uuid: expand(0x180F),
            primary: true,
            characteristics: vec![GattCharacteristic {
                uuid: battery_level,
                properties: Properties::READ,
                descriptors: Vec::new(),
            }],
        }],
    };
    let mut fake = FakeTreadmill::new();
    fake.set_value(battery_level, vec![90]);
    let i = inspect_read_only(
        &mut fake,
        &gatt,
        &InspectOptions::default(),
        &mut AbortSignal::never(),
        &mut |_| {},
    )
    .await;
    assert_eq!(i.reads.len(), 1);
    let a = assess(&Facts::of(&i));
    assert_eq!(a.verdict, Verdict::NotFtms);
    assert!(a.notes.is_empty(), "{:?}", a.notes);
}

#[tokio::test(start_paused = true)]
async fn truncated_feature_value_is_unknown_with_the_decode_error() {
    let config = SimConfig::full_control();
    let mut fake = FakeTreadmill::new();
    // One octet short of the eight the value has.
    fake.set_value(expand(uuid::FITNESS_MACHINE_FEATURE), vec![0; 7]);
    fake.set_value(
        expand(uuid::SUPPORTED_SPEED_RANGE),
        vec![100, 0, 0xD0, 7, 10, 0],
    );
    fake.set_value(
        expand(uuid::SUPPORTED_INCLINATION_RANGE),
        vec![0, 0, 150, 0, 5, 0],
    );
    fake.set_value(TD, Vec::new());
    fake.set_value(expand(uuid::FITNESS_MACHINE_STATUS), Vec::new());
    fake.set_value(CP, Vec::new());
    let i = inspect_read_only(
        &mut fake,
        &sim::gatt_table(&config),
        &InspectOptions::default(),
        &mut AbortSignal::never(),
        &mut |_| {},
    )
    .await;
    assert!(fake.writes().is_empty());
    let facts = Facts::of(&i);
    assert!(!facts.feature_known);
    assert_eq!(facts.speed_range, Some((100, 2000, 10)));
    let a = assess(&facts);
    assert_eq!(a.verdict, Verdict::Unknown);
    assert!(
        a.reason.contains("feature list could not be read"),
        "{}",
        a.reason
    );
}

#[tokio::test(start_paused = true)]
async fn listen_with_zero_packets_keeps_the_verdict_and_notes_the_silence() {
    let config = SimConfig::full_control();
    let sim = SimulatedTreadmill::new(config);
    let mut link = sim.connect();
    let feature = link
        .read(expand(uuid::FITNESS_MACHINE_FEATURE))
        .await
        .unwrap_or_default();
    let mut fake = FakeTreadmill::new();
    fake.set_value(expand(uuid::FITNESS_MACHINE_FEATURE), feature);
    fake.set_value(TD, Vec::new());
    fake.set_value(CP, Vec::new());
    let i = inspect_read_only(
        &mut fake,
        &sim::gatt_table(&config),
        &InspectOptions::default(),
        &mut AbortSignal::never(),
        &mut |_| {},
    )
    .await;
    assert_eq!(i.listen.ended_by, "duration");
    assert!(i.notifications.is_empty());
    let facts = Facts::of(&i);
    assert_eq!((facts.data_packets, facts.packets), (0, 0));
    assert!(facts.live_fields.is_empty());
    let a = assess(&facts);
    assert_eq!(a.verdict, Verdict::ShouldWork);
    assert!(
        a.notes
            .iter()
            .any(|n| n.contains("No treadmill data arrived in 20 s"))
    );
}

/// A machine that never answers the read of one characteristic or the subscription to another.
struct Silent {
    inner: FakeTreadmill,
    read: Option<u128>,
    subscribe: Option<u128>,
}

impl Silent {
    fn new(read: Option<u128>, subscribe: Option<u128>) -> Self {
        let mut inner = FakeTreadmill::new();
        inner.set_value(expand(uuid::FITNESS_MACHINE_FEATURE), vec![0; 8]);
        inner.set_value(
            expand(uuid::SUPPORTED_SPEED_RANGE),
            vec![100, 0, 0xD0, 7, 10, 0],
        );
        inner.set_value(TD, Vec::new());
        inner.set_value(expand(uuid::FITNESS_MACHINE_STATUS), Vec::new());
        Self {
            inner,
            read,
            subscribe,
        }
    }

    async fn check(&mut self, abort: &mut AbortSignal) -> Inspection {
        inspect_read_only(
            self,
            &sim::gatt_table(&SimConfig::full_control()),
            &InspectOptions::default(),
            abort,
            &mut |_| {},
        )
        .await
    }
}

impl Transport for Silent {
    async fn read(&mut self, c: u128) -> Result<Vec<u8>, TransportError> {
        if self.read == Some(c) {
            std::future::pending::<()>().await;
        }
        self.inner.read(c).await
    }

    async fn write(&mut self, c: u128, value: &[u8]) -> Result<(), TransportError> {
        self.inner.write(c, value).await
    }

    async fn subscribe(&mut self, c: u128) -> Result<(), TransportError> {
        if self.subscribe == Some(c) {
            std::future::pending::<()>().await;
        }
        self.inner.subscribe(c).await
    }

    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        self.inner.next_notification().await
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        self.inner.disconnect().await
    }
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_read_ends_in_an_error_and_the_check_goes_on() {
    let mut t = Silent::new(Some(expand(uuid::FITNESS_MACHINE_FEATURE)), None);
    let i = t.check(&mut AbortSignal::never()).await;
    let feature = i.ftms.feature.and_then(|f| f.read_error);
    assert_eq!(feature.as_deref(), Some("no answer within 15 s"));
    assert!(
        i.errors
            .iter()
            .any(|e| e.step.starts_with("read ") && e.message == "no answer within 15 s"),
        "{:?}",
        i.errors
    );
    assert!(i.speed_range.is_some(), "the next values are still read");
    assert_eq!(i.listen.ended_by, "duration");
    assert!(!i.link_lost);
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_subscription_ends_in_an_error_and_the_next_is_made() {
    let mut t = Silent::new(None, Some(TD));
    let i = t.check(&mut AbortSignal::never()).await;
    let subs = &i.listen.subscriptions;
    assert_eq!(subs[0].error.as_deref(), Some("no answer within 15 s"));
    assert!(!subs[0].ok);
    assert!(subs[1].ok, "{subs:?}");
    assert!(i.errors.iter().any(|e| e.step.starts_with("subscribe ")));
    assert_eq!(i.listen.ended_by, "duration");
}

#[tokio::test(start_paused = true)]
async fn an_abort_ends_an_unanswered_read_or_subscription_at_once() {
    for (read, subscribe) in [
        (Some(expand(uuid::FITNESS_MACHINE_FEATURE)), None),
        (None, Some(TD)),
    ] {
        let mut t = Silent::new(read, subscribe);
        let (handle, mut abort) = AbortSignal::new();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            handle.abort();
        });
        let started = tokio::time::Instant::now();
        let i = t.check(&mut abort).await;
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(i.listen.ended_by, "interrupted");
        let last = if read.is_some() {
            i.reads.last().and_then(|r| r.error.clone())
        } else {
            assert_eq!(i.listen.subscriptions.len(), 1);
            i.listen.subscriptions[0].error.clone()
        };
        assert_eq!(last.as_deref(), Some("interrupted before an answer came"));
        assert!(
            i.errors.iter().all(|e| !e.message.contains("interrupted")),
            "{:?}",
            i.errors
        );
    }
}

#[tokio::test(start_paused = true)]
async fn cancel_mid_listen_ends_at_once_and_closes_the_link() {
    let config = SimConfig::full_control();
    let sim = Arc::new(SimulatedTreadmill::new(config));
    let mut t = SimTransport::connect(Arc::clone(&sim));
    let (handle, mut abort) = AbortSignal::new();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        handle.abort();
    });
    let i = inspect_read_only(
        &mut t,
        &sim::gatt_table(&config),
        &InspectOptions::default(),
        &mut abort,
        &mut |_| {},
    )
    .await;
    assert_eq!(i.listen.ended_by, "interrupted");
    assert!(
        (5000..5200).contains(&i.listen.listened_ms),
        "{}",
        i.listen.listened_ms
    );
    assert!(!i.link_lost);
    assert!(!sim.state().connected, "the link is closed, not left open");
}

#[tokio::test(start_paused = true)]
async fn link_lost_mid_listen_is_recorded_and_noted() {
    let config = SimConfig::full_control();
    let sim = Arc::new(SimulatedTreadmill::new(config));
    let mut t = SimTransport::connect(Arc::clone(&sim));
    let dropper = Arc::clone(&sim);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(7)).await;
        dropper.drop_link();
    });
    let i = inspect_read_only(
        &mut t,
        &sim::gatt_table(&config),
        &InspectOptions::default(),
        &mut AbortSignal::never(),
        &mut |_| {},
    )
    .await;
    assert_eq!(i.listen.ended_by, "disconnected");
    assert!(i.link_lost);
    let facts = Facts::of(&i);
    assert!((5..=8).contains(&facts.data_packets), "{facts:?}");
    let a = assess(&facts);
    // Everything needed was read before the drop.
    assert_eq!(a.verdict, Verdict::ShouldWork);
    assert!(a.notes[0].contains("link dropped"));
}

#[tokio::test(start_paused = true)]
async fn link_lost_before_the_feature_was_read_is_unknown() {
    let config = SimConfig::full_control();
    let sim = Arc::new(SimulatedTreadmill::new(config));
    let mut t = SimTransport::connect(Arc::clone(&sim));
    sim.drop_link();
    let i = inspect_read_only(
        &mut t,
        &sim::gatt_table(&config),
        &InspectOptions::default(),
        &mut AbortSignal::never(),
        &mut |_| {},
    )
    .await;
    assert!(i.link_lost);
    assert_eq!(i.listen.ended_by, "not_run");
    let a = assess(&Facts::of(&i));
    assert_eq!(a.verdict, Verdict::Unknown);
    assert!(a.notes[0].contains("link dropped"));
}

#[tokio::test(start_paused = true)]
async fn packet_log_is_bounded_and_counts_what_it_drops() {
    // 20 s of Treadmill Data at 1 Hz against a bound of 5.
    let options = InspectOptions {
        max_packets: 5,
        ..InspectOptions::default()
    };
    let (i, _) = check_profile(Profile::FullControl, options).await;
    assert_eq!(i.notifications.len(), 5);
    let total = Facts::of(&i).packets;
    assert!((19..=21).contains(&total), "{total}");
    assert_eq!(i.packets_dropped, total - 5);
    // The first packets are the ones kept.
    assert!(i.notifications.windows(2).all(|w| w[0].t_ms <= w[1].t_ms));
    assert!(i.notifications[4].t_ms < 6000);
}

#[test]
fn packet_log_limits_exactly() {
    let mut log = PacketLog::new(2);
    assert_eq!(log.limit(), 2);
    for t in 0..2 {
        log.push(t, "control", TD, &[0, 0, 0x64, 0]);
    }
    assert_eq!((log.packets().len(), log.dropped()), (2, 0), "at the limit");
    log.push(2, "control", TD, &[0, 0, 0x65, 0]);
    assert_eq!((log.packets().len(), log.dropped()), (2, 1), "one past");
    assert_eq!(log.packets()[1].raw_hex, "00006400");
    assert_eq!(log.packets()[1].phase, "control");

    let mut none = PacketLog::new(0);
    none.push(0, "listen", TD, &[]);
    assert_eq!(
        (none.packets().len(), none.dropped()),
        (0, 1),
        "a limit of 0"
    );

    assert_eq!(PACKET_LOG_LIMIT, 1000);
}

#[test]
fn app_report_adds_one_key_to_the_report_of_the_tool() {
    use crate::report::{AppReport, AppSection, Settings, Tool};
    let report = crate::blank_report(
        crate::RunInfo {
            tool: Tool {
                name: "fennecpace",
                version: "1.2.3",
            },
            simulator_profile: Some("data-only".to_owned()),
            control: false,
            settings: Settings {
                scan_ms: 0,
                listen_ms: 20_000,
                response_timeout_ms: 5000,
                device_filter: None,
                adapter_filter: None,
            },
        },
        "2026-01-01T00:00:00Z".to_owned(),
    );
    let plain = serde_json::to_value(&report).unwrap_or_default();
    let app = serde_json::to_value(AppReport {
        report,
        app: AppSection {
            verdict: "unknown",
            verdict_reason: "not run".to_owned(),
            notes: Vec::new(),
            packet_limit: PACKET_LOG_LIMIT,
            packets_dropped: 0,
            redacted: Vec::new(),
            control_test: None,
        },
    })
    .unwrap_or_default();
    let (Some(plain), Some(app)) = (plain.as_object(), app.as_object()) else {
        unreachable!("both serialise as objects");
    };
    assert_eq!(app.len(), plain.len() + 1);
    for (key, value) in plain {
        assert_eq!(app.get(key), Some(value), "{key}");
    }
    assert_eq!(app["tool"]["name"], "fennecpace");
    assert_eq!(app["source"], "simulator");
    assert_eq!(app["app"]["packet_limit"], 1000);
    assert!(app["app"]["control_test"].is_null());
}
