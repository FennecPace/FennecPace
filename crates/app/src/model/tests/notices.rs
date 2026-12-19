//! Blocking notices and informational toasts through the model.

use std::time::Duration;

use fennecpace_core::control::belt::{BeltCommand, Effect};
use fennecpace_core::units::Speed;
use fennecpace_ftms::session::CommandOutcome;
use fennecpace_sim::SimConfig;

use super::{Rig, no_machine_stop, running_free_on, secs};
use crate::model::toasts::{BASE_LIFETIME, lifetime};
use crate::model::view::{RunMode, ToastTone};
use crate::model::{SimOp, UiIntent};

#[test]
fn a_blocking_notice_never_expires() {
    // A machine the app can slow but not stop: the run waits for the console.
    let mut rig = running_free_on(no_machine_stop());
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    assert_eq!(
        rig.view().notices.command_failure.title,
        "Stop on the console"
    );
    rig.advance_by(secs(3600), secs(1));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::Free, "the belt still runs");
    assert!(
        view.notices.command_failure.visible,
        "still there after an hour"
    );
    rig.ui(UiIntent::DismissCommandFailure);
    assert!(!rig.view().notices.command_failure.visible);
}

#[test]
fn a_command_failure_stays_until_acknowledged() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.app.effect(Effect::CommandFailed {
        command: BeltCommand::Speed(Speed::from_centi_kmh(1200)),
        outcome: CommandOutcome::ControlNotPermitted,
    });
    rig.tick_model(secs(3600));
    let failure = rig.view().notices.command_failure;
    assert!(failure.visible);
    assert!(
        failure.message.starts_with("Speed 12.0 km/h"),
        "{}",
        failure.message
    );
}

#[test]
fn a_blocking_notice_removes_the_toast_about_the_same_thing() {
    let mut rig = Rig::new(SimConfig::data_only());
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.ui(UiIntent::RequestIncline(20));
    assert_eq!(rig.view().notices.toasts.len(), 2);
    rig.app.effect(Effect::CommandFailed {
        command: BeltCommand::Speed(Speed::from_centi_kmh(1000)),
        outcome: CommandOutcome::ControlNotPermitted,
    });
    let notices = rig.view().notices;
    assert!(notices.command_failure.visible);
    assert_eq!(notices.toasts.len(), 1, "the incline toast stays");
    assert_eq!(notices.recent.len(), 2, "the recent list keeps both");
}

#[test]
fn informational_toasts_expire_on_fed_time() {
    let mut rig = Rig::new(SimConfig::data_only());
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    let toast = rig.view().notices.toasts[0].clone();
    assert!(!rig.view().notices.command_failure.visible);
    let life = lifetime(&toast.title, &toast.message);
    assert!(life > BASE_LIFETIME, "a long text lives longer");
    rig.tick_model(life - Duration::from_millis(1));
    assert_eq!(rig.view().notices.toasts.len(), 1);
    rig.tick_model(Duration::from_millis(1));
    assert!(
        rig.view().notices.toasts.is_empty(),
        "{:?}",
        rig.view().notices.toasts
    );
    assert_eq!(rig.view().notices.recent[0].title, "Data only");
}

#[test]
fn console_change_in_a_free_run_is_a_toast_not_a_sheet() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.advance(secs(1));
    let notices = rig.view().notices;
    assert!(!notices.console_override.visible);
    let toast = notices.toasts.last().cloned().unwrap();
    assert_eq!(toast.title, "Speed changed on the treadmill → 9.0 km/h");
    assert_eq!(toast.message, "FennecPace follows the treadmill.");
    assert_eq!(toast.tone, ToastTone::Warning);
}

#[test]
fn a_failed_connect_is_a_toast_outside_a_run() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    rig.ui(UiIntent::ConnectSimulator);
    assert!(rig.view().notices.toasts.is_empty(), "tried again first");
    rig.tick_model(secs(3));
    rig.tick_model(secs(3));
    let notices = rig.view().notices;
    assert_eq!(rig.view().run.mode, RunMode::None);
    let toast = notices.toasts.last().cloned().unwrap();
    assert_eq!(toast.title, "Could not connect");
    rig.ui(UiIntent::HoldToast(toast.id, true));
    rig.tick_model(secs(60));
    assert_eq!(rig.view().notices.toasts.len(), 1, "held");
    rig.ui(UiIntent::DismissToast(toast.id));
    assert!(rig.view().notices.toasts.is_empty());
}

#[test]
fn speed_and_incline_changed_on_the_console_in_a_free_run_are_one_toast() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.advance(secs(1));
    rig.ui(UiIntent::Sim(SimOp::ChangeIncline(20)));
    rig.advance(secs(1));
    let toasts = rig.view().notices.toasts;
    assert_eq!(toasts.len(), 1, "{toasts:?}");
    assert_eq!(toasts[0].title, "Changed on the treadmill → 9.0 km/h · 2 %");
    // Once it is gone, a new change speaks for itself only.
    rig.advance(secs(10));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.advance(secs(1));
    let toasts = rig.view().notices.toasts;
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].title, "Speed changed on the treadmill → 8.0 km/h");
}
