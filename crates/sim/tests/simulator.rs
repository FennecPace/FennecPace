//! Behaviour tests for `SimulatedTreadmill` through its public API and the `Transport` trait.
#![expect(
    clippy::expect_used,
    reason = "a test should stop at the first unexpected error"
)]

use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_ftms::codec::Uint24;
use fennecpace_ftms::codec::control_point::{Request, Response, ResultCode, StopKind};
use fennecpace_ftms::codec::feature::{FitnessMachineFeature, TargetSettingFeatures};
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::codec::treadmill_data::TreadmillData;
use fennecpace_ftms::transport::{Notification, Transport, TransportError, error_code};
use fennecpace_ftms::uuid;
use fennecpace_sim::{
    BeltState, HR_REST, QUEUE_CAPACITY, SimConfig, SimLink, SimulatedTreadmill, Support,
};

const FEATURE: u128 = uuid::expand(uuid::FITNESS_MACHINE_FEATURE);
const DATA: u128 = uuid::expand(uuid::TREADMILL_DATA);
const SPEED_RANGE: u128 = uuid::expand(uuid::SUPPORTED_SPEED_RANGE);
const INCLINE_RANGE: u128 = uuid::expand(uuid::SUPPORTED_INCLINATION_RANGE);
const CP: u128 = uuid::expand(uuid::FITNESS_MACHINE_CONTROL_POINT);
const STATUS: u128 = uuid::expand(uuid::FITNESS_MACHINE_STATUS);

fn poll<F: Future>(future: F) -> Poll<F::Output> {
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

/// Runs a future that must complete at once.
fn now<F: Future>(future: F) -> F::Output {
    match poll(future) {
        Poll::Ready(output) => output,
        Poll::Pending => unreachable!("simulator future did not complete on first poll"),
    }
}

/// Every notification queued right now.
fn drain(link: &mut SimLink) -> Vec<Notification> {
    let mut out = Vec::new();
    while let Poll::Ready(Ok(n)) = poll(link.next_notification()) {
        out.push(n);
    }
    out
}

fn data_of(notifications: &[Notification]) -> Vec<TreadmillData> {
    notifications
        .iter()
        .filter(|n| n.characteristic == DATA)
        .map(|n| TreadmillData::decode(&n.value).expect("valid treadmill data"))
        .collect()
}

fn statuses_of(notifications: &[Notification]) -> Vec<Status> {
    notifications
        .iter()
        .filter(|n| n.characteristic == STATUS)
        .map(|n| Status::decode(&n.value).expect("valid status"))
        .collect()
}

fn responses_of(notifications: &[Notification]) -> Vec<Response> {
    notifications
        .iter()
        .filter(|n| n.characteristic == CP)
        .map(|n| Response::decode(&n.value).expect("valid response"))
        .collect()
}

/// A machine with a link subscribed to everything it offers.
fn rig(config: SimConfig) -> (SimulatedTreadmill, SimLink) {
    let sim = SimulatedTreadmill::new(config);
    let mut link = sim.connect();
    now(link.subscribe(DATA)).expect("subscribe data");
    now(link.subscribe(STATUS)).expect("subscribe status");
    if config.control_point {
        now(link.subscribe(CP)).expect("subscribe control point");
    }
    (sim, link)
}

/// Writes raw bytes to the control point and returns the result code of the response.
fn send_raw(link: &mut SimLink, bytes: &[u8]) -> ResultCode {
    now(link.write(CP, bytes)).expect("write accepted");
    let responses = responses_of(&drain(link));
    assert_eq!(responses.len(), 1, "exactly one response");
    let response = responses.first().copied().expect("one response");
    assert_eq!(
        response.request_op_code,
        bytes.first().copied().unwrap_or(0)
    );
    response.result
}

fn send(link: &mut SimLink, request: Request) -> ResultCode {
    send_raw(link, &request.encode())
}

/// A full-control rig with control granted and the belt running at `speed`.
fn running_at(config: SimConfig, speed: u16) -> (SimulatedTreadmill, SimLink) {
    let (sim, mut link) = rig(config);
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    assert_eq!(send(&mut link, Request::StartOrResume), ResultCode::Success);
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(speed)),
        ResultCode::Success
    );
    (sim, link)
}

fn instant() -> SimConfig {
    SimConfig {
        acceleration: 0,
        deceleration: 0,
        incline_rate: 0,
        ..SimConfig::full_control()
    }
}

// --- reads and profiles ---------------------------------------------------------------------

#[test]
fn reads_serve_the_configuration() {
    let config = SimConfig::full_control();
    let (_sim, mut link) = rig(config);
    let feature = FitnessMachineFeature::decode(&now(link.read(FEATURE)).expect("read"))
        .expect("valid feature");
    assert!(
        feature
            .target_setting
            .contains(TargetSettingFeatures::SPEED.union(TargetSettingFeatures::INCLINATION))
    );
    let speed = SpeedRange::decode(&now(link.read(SPEED_RANGE)).expect("read"));
    assert_eq!(speed, Ok(config.speed_range));
    let incline = InclinationRange::decode(&now(link.read(INCLINE_RANGE)).expect("read"));
    assert_eq!(incline, Ok(config.inclination_range));
}

#[test]
fn reads_and_subscribes_fail_where_gatt_would() {
    let (_sim, mut link) = rig(SimConfig::full_control());
    assert!(matches!(
        now(link.read(CP)),
        Err(TransportError::Backend(_))
    ));
    assert!(matches!(
        now(link.read(DATA)),
        Err(TransportError::Backend(_))
    ));
    assert!(matches!(
        now(link.subscribe(FEATURE)),
        Err(TransportError::Backend(_))
    ));
    assert!(matches!(
        now(link.write(FEATURE, &[0])),
        Err(TransportError::Backend(_))
    ));
    let unknown = uuid::expand(uuid::HEART_RATE_MEASUREMENT);
    assert!(matches!(
        now(link.read(unknown)),
        Err(TransportError::CharacteristicNotFound { characteristic }) if characteristic == unknown
    ));
}

#[test]
fn profile_b_accepts_incline_and_refuses_speed() {
    let (_sim, mut link) = rig(SimConfig::incline_only());
    let feature = FitnessMachineFeature::decode(&now(link.read(FEATURE)).expect("read"))
        .expect("valid feature");
    assert_eq!(feature.target_setting, TargetSettingFeatures::INCLINATION);
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(1000)),
        ResultCode::OpCodeNotSupported
    );
    assert_eq!(
        send(&mut link, Request::StartOrResume),
        ResultCode::OpCodeNotSupported
    );
    assert_eq!(
        send(&mut link, Request::SetTargetInclination(20)),
        ResultCode::Success
    );
}

#[test]
fn profile_b_variant_refuses_speed_with_control_not_permitted() {
    let config = SimConfig {
        speed_target: Support::Refused(ResultCode::ControlNotPermitted),
        ..SimConfig::incline_only()
    };
    let (_sim, mut link) = rig(config);
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(1000)),
        ResultCode::ControlNotPermitted
    );
}

#[test]
fn profile_c_has_no_control_point_but_still_reports() {
    let (sim, mut link) = rig(SimConfig::data_only());
    let feature = FitnessMachineFeature::decode(&now(link.read(FEATURE)).expect("read"))
        .expect("valid feature");
    assert_eq!(feature.target_setting, TargetSettingFeatures::default());
    assert!(matches!(
        now(link.subscribe(CP)),
        Err(TransportError::CharacteristicNotFound { .. })
    ));
    assert!(matches!(
        now(link.write(CP, &[0x00])),
        Err(TransportError::CharacteristicNotFound { .. })
    ));
    sim.console_start();
    sim.advance(Duration::from_secs(2));
    let notifications = drain(&mut link);
    assert_eq!(
        statuses_of(&notifications),
        [Status::StartedOrResumedByUser]
    );
    assert_eq!(data_of(&notifications).len(), 2);
}

// --- control point --------------------------------------------------------------------------

#[test]
fn control_point_needs_indications_enabled() {
    let sim = SimulatedTreadmill::default();
    let mut link = sim.connect();
    assert!(matches!(
        now(link.write(CP, &[0x00])),
        Err(TransportError::ErrorResponse {
            code: error_code::CCCD_IMPROPERLY_CONFIGURED
        })
    ));
    now(link.subscribe(CP)).expect("subscribe");
    assert!(
        drain(&mut link).is_empty(),
        "the rejected write started no procedure"
    );
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
}

#[test]
fn second_write_before_the_response_is_rejected() {
    let (_sim, mut link) = rig(SimConfig::full_control());
    now(link.write(CP, &[0x00])).expect("first write");
    assert!(matches!(
        now(link.write(CP, &[0x07])),
        Err(TransportError::ErrorResponse {
            code: error_code::PROCEDURE_ALREADY_IN_PROGRESS
        })
    ));
    assert_eq!(responses_of(&drain(&mut link)).len(), 1);
    assert_eq!(send(&mut link, Request::StartOrResume), ResultCode::Success);
}

#[test]
fn empty_write_is_rejected_without_a_response() {
    let (_sim, mut link) = rig(SimConfig::full_control());
    assert!(matches!(
        now(link.write(CP, &[])),
        Err(TransportError::ErrorResponse {
            code: error_code::WRITE_REQUEST_REJECTED
        })
    ));
    assert!(drain(&mut link).is_empty());
}

#[test]
fn request_control_response_bytes() {
    let (_sim, mut link) = rig(SimConfig::full_control());
    now(link.write(CP, &[0x00])).expect("write");
    let notifications = drain(&mut link);
    assert_eq!(notifications.len(), 1);
    assert_eq!(
        notifications.first().map(|n| n.value.as_slice()),
        Some([0x80, 0x00, 0x01].as_slice())
    );
}

#[test]
fn commands_without_control_are_not_permitted() {
    let (_sim, mut link) = rig(SimConfig::full_control());
    for request in [
        Request::Reset,
        Request::SetTargetSpeed(1000),
        Request::SetTargetInclination(10),
        Request::StartOrResume,
        Request::StopOrPause(StopKind::Stop),
    ] {
        assert_eq!(send(&mut link, request), ResultCode::ControlNotPermitted);
    }
    // Malformed parameters are not looked at without control either.
    assert_eq!(
        send_raw(&mut link, &[0x02, 0xE8]),
        ResultCode::ControlNotPermitted
    );
}

#[test]
fn unsupported_op_codes_are_reported_with_or_without_control() {
    let (_sim, mut link) = rig(SimConfig::full_control());
    for op in [0x04, 0x14, 0x15, 0x7F, 0x80, 0xFF] {
        assert_eq!(send_raw(&mut link, &[op]), ResultCode::OpCodeNotSupported);
    }
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    assert_eq!(
        send_raw(&mut link, &[0x05, 0x64, 0x00]),
        ResultCode::OpCodeNotSupported
    );
}

#[test]
fn malformed_parameters_are_invalid() {
    let (_sim, mut link) = rig(SimConfig::full_control());
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    assert_eq!(send_raw(&mut link, &[0x02]), ResultCode::InvalidParameter);
    assert_eq!(
        send_raw(&mut link, &[0x02, 0xE8]),
        ResultCode::InvalidParameter
    );
    assert_eq!(
        send_raw(&mut link, &[0x02, 0xE8, 0x03, 0x00]),
        ResultCode::InvalidParameter
    );
    assert_eq!(
        send_raw(&mut link, &[0x08, 0x00]),
        ResultCode::InvalidParameter
    );
    assert_eq!(
        send_raw(&mut link, &[0x08, 0x03]),
        ResultCode::InvalidParameter
    );
    assert_eq!(
        send_raw(&mut link, &[0x07; 20]),
        ResultCode::InvalidParameter
    );
}

#[test]
fn speed_target_boundaries() {
    let (sim, mut link) = rig(SimConfig::full_control());
    let range = SimConfig::full_control().speed_range;
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    let cases = [
        (0, ResultCode::InvalidParameter),
        (range.minimum() - 1, ResultCode::InvalidParameter),
        (range.minimum(), ResultCode::Success),
        (range.maximum(), ResultCode::Success),
        (range.maximum() + 1, ResultCode::InvalidParameter),
        (u16::MAX, ResultCode::InvalidParameter),
    ];
    for (speed, expected) in cases {
        assert_eq!(
            send(&mut link, Request::SetTargetSpeed(speed)),
            expected,
            "{speed}"
        );
    }
    assert_eq!(
        sim.state().target_speed,
        range.maximum(),
        "refused values change nothing"
    );
    // Off the 0.10 km/h grid: rounded down.
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(1009)),
        ResultCode::Success
    );
    assert_eq!(sim.state().target_speed, 1000);
}

#[test]
fn incline_target_boundaries() {
    let (sim, mut link) = rig(SimConfig::full_control());
    let range = SimConfig::full_control().inclination_range;
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    let cases = [
        (i16::MIN, ResultCode::InvalidParameter),
        (range.minimum() - 1, ResultCode::InvalidParameter),
        (range.minimum(), ResultCode::Success),
        (range.maximum(), ResultCode::Success),
        (range.maximum() + 1, ResultCode::InvalidParameter),
        (i16::MAX, ResultCode::InvalidParameter),
    ];
    for (incline, expected) in cases {
        assert_eq!(
            send(&mut link, Request::SetTargetInclination(incline)),
            expected,
            "{incline}"
        );
    }
    assert_eq!(sim.state().target_incline, range.maximum());
    // Off the 0.5 % grid: 0.7 % becomes 0.5 %.
    assert_eq!(
        send(&mut link, Request::SetTargetInclination(7)),
        ResultCode::Success
    );
    assert_eq!(sim.state().target_incline, 5);
}

#[test]
fn start_pause_resume_stop_and_their_failures() {
    let (sim, mut link) = rig(instant());
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    let pause = Request::StopOrPause(StopKind::Pause);
    let stop = Request::StopOrPause(StopKind::Stop);
    assert_eq!(
        send(&mut link, stop),
        ResultCode::OperationFailed,
        "already stopped"
    );
    assert_eq!(
        send(&mut link, pause),
        ResultCode::OperationFailed,
        "not running"
    );
    assert_eq!(send(&mut link, Request::StartOrResume), ResultCode::Success);
    assert_eq!(sim.state().target_speed, 100, "starts at the range minimum");
    assert_eq!(
        send(&mut link, Request::StartOrResume),
        ResultCode::OperationFailed
    );
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(800)),
        ResultCode::Success
    );
    sim.advance(Duration::from_secs(10));
    assert_eq!(send(&mut link, pause), ResultCode::Success);
    sim.advance(Duration::from_secs(10));
    let paused = sim.state();
    assert_eq!(
        (paused.belt, paused.speed, paused.elapsed_time),
        (BeltState::Paused, 0, 10)
    );
    assert_eq!(send(&mut link, pause), ResultCode::OperationFailed);
    assert_eq!(send(&mut link, Request::StartOrResume), ResultCode::Success);
    sim.advance(Duration::from_secs(1));
    assert_eq!(sim.state().speed, 800, "resumes at the paused target");
    assert_eq!(send(&mut link, stop), ResultCode::Success);
    assert_eq!(sim.state().target_speed, 0);
    assert_eq!(send(&mut link, stop), ResultCode::OperationFailed);
    // No status for the client's own changes (FTMS §4.17.1).
    assert!(statuses_of(&drain(&mut link)).is_empty());
}

#[test]
fn reset_zeroes_the_session_and_ends_control() {
    let (sim, mut link) = running_at(instant(), 1000);
    sim.advance(Duration::from_secs(60));
    assert!(sim.state().total_distance > Uint24::ZERO);
    assert_eq!(send(&mut link, Request::Reset), ResultCode::Success);
    let state = sim.state();
    assert_eq!(state.belt, BeltState::Stopped);
    assert_eq!(state.total_distance, Uint24::ZERO);
    assert_eq!(state.elapsed_time, 0);
    assert!(!state.control_granted);
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(1000)),
        ResultCode::ControlNotPermitted
    );
}

// --- belt model -----------------------------------------------------------------------------

#[test]
fn belt_ramps_from_9_to_17_kmh_in_8_seconds() {
    let (sim, mut link) = running_at(SimConfig::full_control(), 900);
    sim.advance(Duration::from_secs(30));
    assert_eq!(sim.state().speed, 900);
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(1700)),
        ResultCode::Success
    );
    sim.advance(Duration::from_secs(4));
    assert_eq!(sim.state().speed, 1300);
    sim.advance(Duration::from_millis(3999));
    assert!(sim.state().speed < 1700);
    sim.advance(Duration::from_millis(1));
    assert_eq!(sim.state().speed, 1700);
    // Down at 1.50 km/h per second: 8.00 km/h takes 5.33 s.
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(900)),
        ResultCode::Success
    );
    sim.advance(Duration::from_secs(5));
    assert_eq!(sim.state().speed, 950);
    sim.advance(Duration::from_secs(1));
    assert_eq!(sim.state().speed, 900);
}

#[test]
fn incline_moves_at_its_own_rate() {
    let (sim, mut link) = rig(SimConfig::full_control());
    assert_eq!(
        send(&mut link, Request::RequestControl),
        ResultCode::Success
    );
    assert_eq!(
        send(&mut link, Request::SetTargetInclination(50)),
        ResultCode::Success
    );
    sim.advance(Duration::from_secs(5));
    assert_eq!(sim.state().incline, 25);
    sim.advance(Duration::from_secs(5));
    assert_eq!(sim.state().incline, 50);
}

#[test]
fn distance_is_the_integral_of_belt_speed() {
    let (sim, mut link) = running_at(instant(), 1000);
    drain(&mut link);
    sim.advance(Duration::from_secs(360));
    assert_eq!(sim.state().total_distance.get(), 1000);
    let last = data_of(&drain(&mut link)).last().copied();
    assert_eq!(
        last.and_then(|d| d.total_distance).map(Uint24::get),
        Some(1000)
    );
    assert_eq!(last.and_then(|d| d.elapsed_time), Some(360));
}

#[test]
fn distance_counts_the_ramp() {
    // 0 to 3.60 km/h at 0.36 km/h per s takes 10 s at 1.80 km/h average: 5 m.
    let config = SimConfig {
        acceleration: 36,
        speed_range: SpeedRange::new(36, 2000, 1).expect("valid range"),
        ..SimConfig::full_control()
    };
    let (sim, _link) = running_at(config, 360);
    sim.advance(Duration::from_secs(10));
    let state = sim.state();
    assert_eq!(state.speed, 360);
    assert_eq!(state.total_distance.get(), 5);
}

#[test]
fn zero_rates_jump_and_maximum_rates_are_near_instant() {
    let (sim, _link) = running_at(instant(), 2000);
    sim.advance(Duration::from_nanos(1));
    assert_eq!(sim.state().speed, 2000);

    let fast = SimConfig {
        acceleration: u16::MAX,
        ..SimConfig::full_control()
    };
    let (sim, _link) = running_at(fast, 2000);
    sim.advance(Duration::from_millis(30));
    assert!(sim.state().speed < 2000);
    sim.advance(Duration::from_millis(1));
    assert_eq!(sim.state().speed, 2000);
}

#[test]
fn treadmill_data_is_notified_once_per_virtual_second() {
    let (sim, mut link) = rig(SimConfig::full_control());
    sim.advance(Duration::ZERO);
    assert!(drain(&mut link).is_empty());
    sim.advance(Duration::from_millis(999));
    assert!(drain(&mut link).is_empty());
    sim.advance(Duration::from_millis(1));
    assert_eq!(data_of(&drain(&mut link)).len(), 1);
    sim.advance(Duration::from_millis(3500));
    assert_eq!(data_of(&drain(&mut link)).len(), 3);
    assert_eq!(sim.state().now, Duration::from_millis(4500));
}

#[test]
fn pending_wait_completes_after_advance() {
    let (sim, mut link) = rig(SimConfig::full_control());
    let mut wait = pin!(link.next_notification());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(wait.as_mut().poll(&mut cx).is_pending());
    sim.advance(Duration::from_secs(1));
    assert!(matches!(
        wait.as_mut().poll(&mut cx),
        Poll::Ready(Ok(Notification {
            characteristic: DATA,
            ..
        }))
    ));
}

// --- limits ---------------------------------------------------------------------------------

#[test]
fn advance_by_duration_max_saturates_every_counter() {
    let (sim, mut link) = running_at(instant(), 2000);
    drain(&mut link);
    sim.advance(Duration::MAX);
    let state = sim.state();
    assert_eq!(state.now, Duration::MAX);
    assert_eq!(state.total_distance, Uint24::MAX);
    assert_eq!(state.elapsed_time, u16::MAX);
    assert!(state.dropped_notifications > 0);
    let data = data_of(&drain(&mut link));
    assert_eq!(data.len(), QUEUE_CAPACITY);
    // The clock is pinned at its maximum; more time changes nothing.
    sim.advance(Duration::MAX);
    assert_eq!(sim.state().now, Duration::MAX);
    assert!(drain(&mut link).is_empty());
}

#[test]
fn long_run_keeps_the_last_queue_capacity_seconds_and_counts_the_rest() {
    let (sim, mut link) = running_at(instant(), 1000);
    drain(&mut link);
    sim.advance(Duration::from_secs(10 * 3600));
    let state = sim.state();
    assert_eq!(state.total_distance.get(), 100_000);
    assert_eq!(state.elapsed_time, 36_000);
    let data = data_of(&drain(&mut link));
    assert_eq!(data.len(), QUEUE_CAPACITY);
    assert_eq!(
        data.last().and_then(|d| d.elapsed_time),
        Some(36_000),
        "the newest second is kept"
    );
    let skipped = 36_000 - u64::try_from(QUEUE_CAPACITY).expect("small");
    assert_eq!(state.dropped_notifications, skipped);
}

#[test]
fn distance_stops_at_uint24_max_and_elapsed_at_u16_max() {
    // 20 km/h is 50/9 m/s: 3 019 896 s give exactly 16 777 200 m, 15 m short of the maximum.
    let (sim, _link) = running_at(instant(), 2000);
    sim.advance(Duration::from_secs(65_535));
    assert_eq!(sim.state().elapsed_time, u16::MAX);
    sim.advance(Duration::from_secs(1));
    assert_eq!(
        sim.state().elapsed_time,
        u16::MAX,
        "saturates, does not roll over"
    );
    sim.advance(Duration::from_secs(3_019_896 - 65_536));
    assert_eq!(sim.state().total_distance.get(), 16_777_200);
    sim.advance(Duration::from_secs(10));
    assert_eq!(sim.state().total_distance, Uint24::MAX);
}

#[test]
fn queue_is_bounded_and_keeps_the_control_point_response() {
    let (sim, mut link) = rig(SimConfig::full_control());
    now(link.write(CP, &[0x00])).expect("write");
    for _ in 0..200 {
        sim.advance(Duration::from_secs(1));
    }
    let notifications = drain(&mut link);
    assert_eq!(notifications.len(), QUEUE_CAPACITY);
    assert_eq!(responses_of(&notifications).len(), 1);
    assert_eq!(sim.state().dropped_notifications, 200 - 63);
}

// --- console and faults ---------------------------------------------------------------------

#[test]
fn console_speed_overrides_the_app_and_is_notified() {
    let (sim, mut link) = running_at(SimConfig::full_control(), 1200);
    drain(&mut link);
    sim.console_set_speed(805);
    let state = sim.state();
    assert_eq!(state.target_speed, 800, "rounded down to the increment");
    assert!(state.control_granted, "the client keeps control");
    assert_eq!(
        statuses_of(&drain(&mut link)),
        [Status::TargetSpeedChanged(800)]
    );
    // Clamped into the range at both ends.
    sim.console_set_speed(u16::MAX);
    sim.console_set_speed(0);
    sim.console_set_incline(i16::MIN);
    sim.console_set_incline(i16::MAX);
    assert_eq!(
        statuses_of(&drain(&mut link)),
        [
            Status::TargetSpeedChanged(2000),
            Status::TargetSpeedChanged(100),
            Status::TargetInclineChanged(0),
            Status::TargetInclineChanged(150),
        ]
    );
}

#[test]
fn console_start_pause_and_stop_are_notified() {
    let (sim, mut link) = rig(SimConfig::incline_only());
    sim.console_start();
    sim.console_start();
    sim.console_pause();
    sim.console_start();
    sim.console_stop();
    sim.console_stop();
    assert_eq!(
        statuses_of(&drain(&mut link)),
        [
            Status::StartedOrResumedByUser,
            Status::StoppedOrPausedByUser(StopKind::Pause),
            Status::StartedOrResumedByUser,
            Status::StoppedOrPausedByUser(StopKind::Stop),
        ]
    );
}

#[test]
fn safety_key_stops_the_belt_at_once() {
    let (sim, mut link) = running_at(SimConfig::full_control(), 1200);
    sim.advance(Duration::from_secs(20));
    drain(&mut link);
    sim.pull_safety_key();
    sim.pull_safety_key();
    let state = sim.state();
    assert_eq!(
        (state.belt, state.speed, state.safety_key_in),
        (BeltState::Stopped, 0, false)
    );
    assert_eq!(statuses_of(&drain(&mut link)), [Status::StoppedBySafetyKey]);
    assert_eq!(
        send(&mut link, Request::StartOrResume),
        ResultCode::OperationFailed
    );
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(1000)),
        ResultCode::OperationFailed
    );
    sim.console_start();
    assert_eq!(
        sim.state().belt,
        BeltState::Stopped,
        "console start needs the key too"
    );
    sim.insert_safety_key();
    assert_eq!(send(&mut link, Request::StartOrResume), ResultCode::Success);
}

#[test]
fn console_taking_control_is_notified_and_enforced() {
    let (sim, mut link) = running_at(SimConfig::full_control(), 1200);
    drain(&mut link);
    sim.console_take_control();
    assert_eq!(
        statuses_of(&drain(&mut link)),
        [Status::ControlPermissionLost]
    );
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(1000)),
        ResultCode::ControlNotPermitted
    );
    sim.console_take_control();
    assert!(drain(&mut link).is_empty(), "nothing to lose a second time");
}

#[test]
fn link_drop_disconnects_everything_and_the_belt_keeps_running() {
    let (sim, mut link) = running_at(instant(), 1200);
    sim.advance(Duration::from_millis(500));
    {
        let mut wait = pin!(link.next_notification());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        sim.drop_link();
        assert!(matches!(
            wait.as_mut().poll(&mut cx),
            Poll::Ready(Err(TransportError::Disconnected))
        ));
    }
    assert!(matches!(
        now(link.read(FEATURE)),
        Err(TransportError::Disconnected)
    ));
    assert!(matches!(
        now(link.write(CP, &[0x00])),
        Err(TransportError::Disconnected)
    ));
    assert!(matches!(
        now(link.subscribe(DATA)),
        Err(TransportError::Disconnected)
    ));
    assert!(now(link.disconnect()).is_ok());
    sim.advance(Duration::from_secs(5));
    let state = sim.state();
    assert!(!state.connected && !state.control_granted);
    assert_eq!((state.belt, state.speed), (BeltState::Running, 1200));
}

#[test]
fn link_drop_can_stop_the_belt() {
    let config = SimConfig {
        stop_on_link_loss: true,
        ..instant()
    };
    let (sim, _link) = running_at(config, 1200);
    sim.drop_link();
    sim.advance(Duration::from_secs(1));
    assert_eq!(
        (sim.state().belt, sim.state().speed),
        (BeltState::Stopped, 0)
    );
}

#[test]
fn reconnect_is_a_fresh_link() {
    let (sim, mut old) = running_at(instant(), 1200);
    sim.advance(Duration::from_secs(3));
    sim.drop_link();
    let mut link = sim.connect();
    assert!(matches!(
        now(old.read(FEATURE)),
        Err(TransportError::Disconnected)
    ));
    sim.advance(Duration::from_secs(1));
    assert!(
        drain(&mut link).is_empty(),
        "nothing subscribed, nothing stored (FTMS §4.18)"
    );
    now(link.subscribe(CP)).expect("subscribe");
    now(link.subscribe(DATA)).expect("subscribe");
    assert_eq!(
        send(&mut link, Request::SetTargetSpeed(1000)),
        ResultCode::ControlNotPermitted,
        "control does not survive the link"
    );
    sim.advance(Duration::from_secs(1));
    assert_eq!(data_of(&drain(&mut link)).len(), 1);
    // A second connect replaces this one.
    let _third = sim.connect();
    assert!(matches!(
        now(link.read(FEATURE)),
        Err(TransportError::Disconnected)
    ));
}

#[test]
fn repeated_subscribe_and_disconnect_are_harmless() {
    let sim = SimulatedTreadmill::default();
    let mut link = sim.connect();
    for _ in 0..3 {
        now(link.subscribe(DATA)).expect("subscribe");
    }
    sim.advance(Duration::from_secs(1));
    assert_eq!(
        drain(&mut link).len(),
        1,
        "one notification per tick, not per subscribe"
    );
    for _ in 0..3 {
        assert!(now(link.disconnect()).is_ok());
    }
    assert!(!sim.state().connected);
    for _ in 0..3 {
        let mut again = sim.connect();
        now(again.subscribe(DATA)).expect("subscribe");
        assert!(now(again.disconnect()).is_ok());
    }
}

// --- cancel-safety --------------------------------------------------------------------------

#[test]
fn dropping_a_pending_notification_wait_loses_nothing() {
    let (sim, mut link) = rig(SimConfig::full_control());
    drain(&mut link);
    {
        // A wait that is still pending when it is dropped, as when an operation wins a select.
        let mut wait = pin!(link.next_notification());
        assert!(
            wait.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    sim.advance(Duration::from_secs(1));
    let after = drain(&mut link);
    assert_eq!(data_of(&after).len(), 1, "the next wait gets the data");
}

#[test]
fn without_a_heart_rate_sensor_no_heart_rate_is_reported() {
    let (sim, mut link) = running_at(SimConfig::full_control(), 1000);
    sim.advance(Duration::from_secs(3));
    let data = data_of(&drain(&mut link));
    assert!(!data.is_empty());
    assert!(data.iter().all(|d| d.heart_rate.is_none()));
}

#[test]
fn the_simulated_heart_rate_rests_then_settles_on_the_belt_speed() {
    let (sim, mut link) = rig(SimConfig::full_control());
    sim.fit_heart_rate_sensor();
    sim.advance(Duration::from_secs(2));
    let resting = data_of(&drain(&mut link));
    assert_eq!(resting.last().and_then(|d| d.heart_rate), Some(HR_REST));
    // 10 km/h on the flat settles at 70 + 7 * 10 = 140 bpm, rising on the way.
    sim.console_set_speed(1000);
    sim.console_start();
    sim.advance(Duration::from_secs(30));
    let rising: Vec<u8> = data_of(&drain(&mut link))
        .iter()
        .filter_map(|d| d.heart_rate)
        .collect();
    assert!(rising.windows(2).all(|w| w[0] <= w[1]), "{rising:?}");
    sim.advance(Duration::from_secs(300));
    let settled = data_of(&drain(&mut link)).last().and_then(|d| d.heart_rate);
    assert_eq!(settled, Some(140));
}

#[test]
fn the_simulated_heart_rate_stops_at_200_bpm() {
    let (sim, mut link) = rig(SimConfig::full_control());
    sim.fit_heart_rate_sensor();
    sim.console_set_speed(2000);
    sim.console_start();
    sim.advance(Duration::from_secs(600));
    let top = data_of(&drain(&mut link)).last().and_then(|d| d.heart_rate);
    assert_eq!(top, Some(200), "70 + 7 * 20 = 210, held at 200");
}
