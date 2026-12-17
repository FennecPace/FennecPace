//! Simulator profiles where the app cannot write everything: the controls say so.

use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::UiIntent;
use crate::model::view::{ControlResult, LinkState, RunMode, Support};

#[test]
fn incline_only_profile_shows_speed_unavailable() {
    let mut rig = Rig::new(SimConfig::incline_only());
    rig.connect();
    let view = rig.view();
    assert_eq!(view.connection.link, LinkState::InControl);
    assert_eq!(view.connection.capabilities.speed_target, Support::No);
    assert_eq!(view.connection.capabilities.incline_target, Support::Yes);
    assert!(!view.run.speed_writable);
    assert!(view.run.incline_writable);
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let before = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(1000));
    let toasts = rig.view().notices.toasts;
    assert_eq!(
        toasts.last().map(|t| t.title.as_str()),
        Some("Speed is set on the console"),
        "not silent"
    );
    rig.ui(UiIntent::RequestIncline(40));
    rig.advance(secs(2));
    let writes = rig.writes_since(before);
    assert!(
        !writes
            .iter()
            .any(|r| matches!(r, Request::SetTargetSpeed(_)))
    );
    assert!(writes.contains(&Request::SetTargetInclination(40)));
}

#[test]
fn incline_only_stop_ends_the_run_and_sends_the_user_to_the_console() {
    let mut rig = Rig::new(SimConfig::incline_only());
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(1));
    let view = rig.view();
    assert_eq!(view.connection.capabilities.start_stop, Support::No);
    assert_eq!(view.run.mode, RunMode::None, "the run does not wait");
    assert!(view.run.finished.visible);
    assert!(
        view.run.finished.belt_may_move,
        "the belt still runs: the summary warns"
    );
    rig.ui(UiIntent::Sim(crate::model::SimOp::StopBelt));
    rig.advance(secs(10));
    let finished = rig.view().run.finished;
    assert!(finished.visible);
    assert!(!finished.belt_may_move, "the machine says it stands");
}

#[test]
fn data_only_profile_shows_both_unavailable() {
    let mut rig = Rig::new(SimConfig::data_only());
    rig.connect();
    let view = rig.view();
    assert_eq!(view.connection.link, LinkState::Connected);
    assert_eq!(view.connection.control_result, ControlResult::NotRequested);
    assert_eq!(
        view.connection.control_detail,
        "no control point: data only"
    );
    assert!(!view.run.speed_writable);
    assert!(!view.run.incline_writable);
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let before = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(1000));
    let toasts = rig.view().notices.toasts;
    assert_eq!(toasts.last().map(|t| t.title.as_str()), Some("Data only"));
    rig.ui(UiIntent::RequestIncline(20));
    rig.advance(secs(5));
    assert!(rig.writes_since(before).is_empty());
    // Data still flows and is recorded.
    assert!(rig.view().run.telemetry.live);
    assert!(rig.view().run.telemetry.speed > 0);
}
