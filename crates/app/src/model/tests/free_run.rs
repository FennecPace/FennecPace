//! Free run end to end.

use std::time::Duration;

use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::{BeltState, SimConfig};

use super::{Rig, secs};
use crate::model::settings::Settings;
use crate::model::typed::Target;
use crate::model::view::{LinkState, RunMode, RunPhase, Support};
use crate::model::{UiIntent, Units};

#[test]
fn capabilities_card_is_filled_from_the_machine() {
    let rig = Rig::connected();
    let view = rig.view().connection;
    assert_eq!(view.link, LinkState::InControl);
    let caps = view.capabilities;
    assert!(caps.known);
    assert_eq!(caps.speed_target, Support::Yes);
    assert_eq!(caps.incline_target, Support::Yes);
    assert_eq!(caps.status_events, Support::Yes);
    // Start/stop is learned from the first answer, not assumed.
    assert_eq!(caps.start_stop, Support::Unknown);
    assert_eq!(
        (caps.speed_min, caps.speed_max, caps.speed_step),
        (100, 2000, 10)
    );
    assert_eq!(
        (caps.incline_min, caps.incline_max, caps.incline_step),
        (0, 150, 5)
    );
}

#[test]
fn free_run_waits_for_the_belt_and_sends_nothing_by_itself() {
    let mut rig = Rig::connected();
    let before = rig.write_count();
    rig.ui(UiIntent::StartFreeRun);
    rig.advance(secs(5));
    let view = rig.view().run;
    assert_eq!(view.mode, RunMode::Free);
    assert_eq!(view.phase, RunPhase::WaitingForBelt);
    assert!(rig.moving_writes_since(before).is_empty());
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
}

#[test]
fn quick_speed_is_ramped_and_shown_accepted_only_when_reached() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    assert_eq!(rig.view().run.phase, RunPhase::Running);
    let before = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(Duration::from_millis(300));
    let targets = rig.view().run.targets;
    assert!(targets.speed_pending);
    assert_eq!(targets.speed_requested, 1000);
    assert_ne!(
        (targets.speed, targets.speed_accepted),
        (1000, true),
        "not shown as set while ramping"
    );
    rig.advance(secs(30));
    let targets = rig.view().run.targets;
    assert_eq!((targets.speed, targets.speed_accepted), (1000, true));
    assert!(!targets.speed_pending);
    // Ramp: every speed write is at most one ramp step (1.00 km/h, the default) above the one
    // before.
    let speeds: Vec<u16> = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(v) => Some(*v),
            _ => None,
        })
        .collect();
    assert!(speeds.len() > 2, "ramped in steps: {speeds:?}");
    assert!(speeds.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] <= 100));
    assert_eq!(speeds.last(), Some(&1000));
    assert_eq!(rig.sim_target(), 1000);
}

#[test]
fn quick_speed_above_the_cap_is_locked_and_clamped() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    let quick = rig.view().run.quick_speeds;
    let locked: Vec<i32> = quick.iter().filter(|b| b.locked).map(|b| b.value).collect();
    // App default cap 12.0 km/h.
    assert_eq!(locked, vec![1400, 1600]);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1400));
    let view = rig.view().notices;
    assert!(!view.command_failure.visible, "informational, not blocking");
    let toast = &view.toasts[0];
    assert_eq!(toast.title, "Target limited");
    assert!(toast.message.contains("your limit"), "{}", toast.message);
    rig.advance(secs(40));
    assert_eq!(rig.sim_target(), 1200);
    assert_eq!(rig.view().run.targets.speed, 1200);
}

#[test]
fn target_limited_toast_reads_in_the_display_units() {
    for (units, message) in [
        (
            Units::Metric,
            "Asked for 14.0 km/h; 12.0 km/h is sent instead: your limit.",
        ),
        (
            Units::Imperial,
            "Asked for 8.7 mph; 7.5 mph is sent instead: your limit.",
        ),
    ] {
        let settings = Settings {
            units,
            ..super::rig_settings()
        };
        let mut rig = Rig::with(
            settings,
            Some("simulated-treadmill"),
            SimConfig::full_control(),
        );
        rig.connect();
        rig.ui(UiIntent::StartFreeRun);
        rig.start_belt();
        rig.ui(UiIntent::RequestSpeed(1400));
        let toast = &rig.view().notices.toasts[0];
        assert_eq!(toast.title, "Target limited");
        assert_eq!(toast.message, message);
    }
}

#[test]
fn incline_limited_toast_drops_a_zero_decimal() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    // Default cap 10 %.
    rig.ui(UiIntent::RequestIncline(125));
    let toast = &rig.view().notices.toasts[0];
    assert_eq!(
        toast.message,
        "Asked for 12.5 %; 10 % is sent instead: your limit."
    );
}

#[test]
fn quick_incline_above_the_cap_is_locked() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    let quick = rig.view().run.quick_inclines;
    let locked: Vec<i32> = quick.iter().filter(|b| b.locked).map(|b| b.value).collect();
    // App default cap 10 %, below the machine maximum of 15 %.
    assert_eq!(locked, vec![120]);
}

#[test]
fn quick_buttons_are_held_to_the_machine_maximum_when_the_cap_is_higher() {
    let settings = Settings {
        cap_speed: 2500,
        cap_incline: 400,
        ..super::rig_settings()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    // Before connecting no machine range is known: the cap alone decides.
    let view = rig.view().run;
    assert!(view.quick_speeds.iter().all(|b| !b.locked));
    assert!(view.quick_inclines.iter().all(|b| !b.locked));
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    let view = rig.view().run;
    assert!(
        view.quick_speeds.iter().all(|b| !b.locked),
        "20 km/h machine"
    );
    assert!(
        view.quick_inclines.iter().all(|b| !b.locked),
        "15 % machine"
    );
}

#[test]
fn incline_request_is_written_and_accepted() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestIncline(30));
    rig.advance(secs(2));
    let targets = rig.view().run.targets;
    assert_eq!((targets.incline, targets.incline_accepted), (30, true));
    assert_eq!(rig.device.sim.state().target_incline, 30);
}

#[test]
fn auto_lap_and_manual_lap_flash() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1200));
    // 1 km at up to 12 km/h takes about 5 minutes.
    rig.advance_by(secs(330), Duration::from_millis(250));
    let run = rig.view().run;
    assert_eq!(run.laps.len(), 1);
    assert!(run.laps[0].auto);
    assert_eq!(run.laps[0].distance_m, 1000);
    assert_eq!(run.lap_flash.serial, 1);
    assert_eq!(run.lap_flash.number, 1);
    rig.advance(secs(20));
    rig.ui(UiIntent::Lap);
    let run = rig.view().run;
    assert_eq!(run.laps.len(), 2);
    assert!(!run.laps[1].auto);
    assert_eq!(run.lap_flash.serial, 2);
    assert_eq!(run.telemetry.lap_number, 3);
}

#[test]
fn pause_then_stop_saves_the_run_to_history() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(60));
    rig.ui(UiIntent::Pause);
    rig.advance(secs(1));
    assert_eq!(rig.view().run.phase, RunPhase::Paused);
    assert_eq!(rig.device.sim.state().belt, BeltState::Paused);
    let elapsed = rig.view().run.telemetry.elapsed_s;
    rig.advance(secs(10));
    assert_eq!(
        rig.view().run.telemetry.elapsed_s,
        elapsed,
        "paused time not counted"
    );
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(15));
    assert!(rig.stopped_by_app(before));
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert_eq!(view.history.runs.len(), 1);
    let saved = &view.history.runs[0];
    assert_eq!(saved.name, "Free run");
    assert!(saved.distance_m > 0);
    assert_eq!(saved.date, "Wed 9 Dec");
    assert_eq!(rig.app.history().runs().len(), 1);
}

#[test]
fn stop_with_gentle_stop_ramps_down_before_stopping() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    let writes = rig.writes_since(before);
    let first_stop = writes
        .iter()
        .position(|r| matches!(r, Request::StopOrPause(_)))
        .expect("stop sent");
    assert!(
        writes[..first_stop]
            .iter()
            .any(|r| matches!(r, Request::SetTargetSpeed(v) if *v <= 400)),
        "ramped to walking pace first: {writes:?}"
    );
    assert_eq!(rig.view().run.mode, RunMode::None);
}

#[test]
fn stop_is_shown_as_stopping_from_the_hold_until_the_run_ends() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    assert!(!rig.view().run.stopping, "no Stop asked for yet");
    rig.ui(UiIntent::Stop);
    // At once, before the belt has slowed at all: the hold was taken.
    let run = rig.view().run;
    assert!(run.stopping);
    assert_eq!(run.mode, RunMode::Free, "the run is still open");
    // The belt first ramps down to a walk; all that time the screen says so.
    rig.advance(secs(3));
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::Free);
    assert!(run.stopping);
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
    // A second Stop during the ramp means now.
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(1));
    assert!(rig.stopped_by_app(before));
    rig.advance(secs(15));
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::None);
    assert!(!run.stopping, "nothing is being stopped without a run");
}

/// A free run on a machine that reports its range as 0.5 to 12.0 mph in steps of 0.1 mph.
fn run_on_a_machine_in_miles(units: Units, cap_speed: u16) -> Rig {
    let settings = Settings {
        units,
        cap_speed,
        ..super::rig_settings()
    };
    let mut config = SimConfig::full_control();
    config.speed_range = fennecpace_ftms::codec::range::SpeedRange::new(80, 1932, 16).unwrap();
    let mut rig = Rig::with(settings, Some("simulated-treadmill"), config);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig
}

fn last_speed_written(rig: &Rig, from: usize) -> Option<u16> {
    rig.writes_since(from).iter().rev().find_map(|r| match r {
        Request::SetTargetSpeed(speed) => Some(*speed),
        _ => None,
    })
}

#[test]
fn plus_and_minus_step_a_tenth_of_a_mile_on_a_machine_that_counts_in_miles() {
    // The machine decides, not the display unit.
    for units in [Units::Metric, Units::Imperial] {
        let mut rig = run_on_a_machine_in_miles(units, 2000);
        rig.ui(UiIntent::RequestSpeed(1320)); // 8.2 mph
        rig.advance(secs(40));
        // 8.3, 8.4, 8.3 mph.
        for (delta, sent) in [(10, 1336), (10, 1352), (-10, 1336)] {
            let from = rig.write_count();
            rig.ui(UiIntent::RequestSpeedDelta(delta));
            rig.advance(secs(5));
            assert_eq!(last_speed_written(&rig, from), Some(sent), "{units:?}");
        }
        // Presses in quick succession add up: 8.6 mph.
        let from = rig.write_count();
        for _ in 0..3 {
            rig.ui(UiIntent::RequestSpeedDelta(10));
        }
        rig.advance(secs(5));
        assert_eq!(last_speed_written(&rig, from), Some(1385), "{units:?}");
    }
}

#[test]
fn each_press_changes_the_display_in_miles_on_a_machine_that_counts_in_kilometres() {
    let settings = Settings {
        units: Units::Imperial,
        cap_speed: 1050,
        ..super::rig_settings()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000)); // 6.2 mph
    rig.advance(secs(40));
    // 6.3, 6.4, 6.5, 6.4 mph, and the limit of 10.5 km/h holds.
    for (delta, sent) in [(10, 1010), (10, 1030), (10, 1050), (-10, 1030), (20, 1050)] {
        let from = rig.write_count();
        rig.ui(UiIntent::RequestSpeedDelta(delta));
        rig.advance(secs(5));
        assert_eq!(last_speed_written(&rig, from), Some(sent), "{delta}");
    }
}

#[test]
fn a_quick_speed_goes_to_the_nearest_tenth_of_a_mile_and_its_button_is_marked() {
    use crate::model::view::QuickState;
    let mut rig = run_on_a_machine_in_miles(Units::Metric, 2000);
    let from = rig.write_count();
    rig.ui(UiIntent::QuickSpeed(1000));
    let marked = |rig: &Rig| -> Vec<(i32, QuickState)> {
        rig.view()
            .run
            .quick_speeds
            .iter()
            .filter(|b| b.state != QuickState::None)
            .map(|b| (b.value, b.state))
            .collect()
    };
    assert_eq!(marked(&rig), [(1000, QuickState::Requested)]);
    rig.advance(secs(40));
    assert_eq!(last_speed_written(&rig, from), Some(998)); // 6.2 mph
    assert_eq!(marked(&rig).iter().map(|m| m.0).collect::<Vec<_>>(), [1000]);
}

#[test]
fn the_cap_holds_on_a_machine_that_counts_in_miles() {
    let mut rig = run_on_a_machine_in_miles(Units::Metric, 1200);
    // 12.0 km/h is nearest to 7.5 mph, which is above the cap: 7.4 mph, without a warning.
    let from = rig.write_count();
    rig.ui(UiIntent::QuickSpeed(1200));
    assert!(rig.view().notices.toasts.is_empty());
    rig.advance(secs(40));
    assert_eq!(last_speed_written(&rig, from), Some(1191));
    // One more press stops at the cap and says so.
    rig.ui(UiIntent::RequestSpeedDelta(10));
    assert_eq!(rig.view().notices.toasts[0].title, "Target limited");
    rig.advance(secs(5));
    assert_eq!(last_speed_written(&rig, from), Some(1200));
}

#[test]
fn plus_and_minus_move_the_incline_on_a_machine_with_steps_of_one_percent() {
    let mut config = SimConfig::full_control();
    config.inclination_range =
        fennecpace_ftms::codec::range::InclinationRange::new(0, 150, 10).unwrap();
    let mut rig = Rig::with(super::rig_settings(), Some("simulated-treadmill"), config);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let mut press = |delta| {
        rig.ui(UiIntent::RequestInclineDelta(delta));
        rig.advance(Duration::from_secs(10));
        rig.device.sim.state().target_incline
    };
    assert_eq!(press(5), 10);
    assert_eq!(press(5), 20);
    assert_eq!(press(-5), 10);
    assert_eq!(press(-5), 0);
    assert_eq!(press(-5), 0, "held at the minimum");
}

#[test]
fn plus_and_minus_move_the_speed_on_a_machine_with_steps_of_half_a_kilometre_per_hour() {
    let mut config = SimConfig::full_control();
    config.speed_range = fennecpace_ftms::codec::range::SpeedRange::new(100, 2000, 50).unwrap();
    let mut rig = Rig::with(super::rig_settings(), Some("simulated-treadmill"), config);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(800));
    rig.advance(Duration::from_secs(20));
    let mut press = |delta| {
        rig.ui(UiIntent::RequestSpeedDelta(delta));
        rig.advance(Duration::from_secs(10));
        rig.sim_target()
    };
    assert_eq!(press(10), 850);
    assert_eq!(press(10), 900);
    assert_eq!(press(-10), 850);
}

#[test]
fn one_press_moves_the_incline_by_the_chosen_step_in_whole_steps_of_the_treadmill() {
    // (step the treadmill reports, step typed in Settings, what one press moves), 0.1 %.
    for (machine, chosen, moved) in [
        (1, "0.1", 1),
        (1, "0.5", 5),
        (1, "3", 30),
        (5, "0.1", 5),
        (5, "2", 20),
        (10, "0.5", 10),
        // Not a whole number of its steps: up to the next.
        (3, "0.5", 6),
    ] {
        let mut config = SimConfig::full_control();
        config.speed_range = fennecpace_ftms::codec::range::SpeedRange::new(100, 2000, 5).unwrap();
        config.inclination_range =
            fennecpace_ftms::codec::range::InclinationRange::new(0, 150, machine).unwrap();
        let mut rig = Rig::with(super::rig_settings(), Some("simulated-treadmill"), config);
        rig.connect();
        rig.ui(UiIntent::TypeValue(Target::InclineStep, chosen.to_owned()));
        rig.ui(UiIntent::StartFreeRun);
        rig.start_belt();
        rig.ui(UiIntent::RequestSpeed(800));
        rig.advance(Duration::from_secs(20));
        // The speed follows the treadmill's step alone.
        rig.ui(UiIntent::RequestSpeedDelta(10));
        rig.ui(UiIntent::RequestInclineDelta(5));
        rig.advance(Duration::from_secs(10));
        let case = format!("steps of {machine}, chosen {chosen}");
        assert_eq!(rig.sim_target(), 805, "{case}");
        assert_eq!(
            rig.view().connection.incline_press,
            i32::from(moved),
            "{case}"
        );
        assert_eq!(rig.device.sim.state().target_incline, moved, "{case}");
        rig.ui(UiIntent::RequestInclineDelta(-5));
        rig.advance(Duration::from_secs(10));
        assert_eq!(rig.device.sim.state().target_incline, 0, "{case}");
    }
}

#[test]
fn the_incline_step_is_a_preset_or_a_custom_one_within_its_range() {
    let mut rig = Rig::new(SimConfig::full_control());
    for (place, step) in [(0, 5), (1, 10), (2, 20)] {
        rig.ui(UiIntent::SetInclineStepPreset(place));
        let view = rig.view().settings;
        assert_eq!((view.incline_step, view.incline_step_preset), (step, place));
    }
    rig.ui(UiIntent::SetInclineStepPreset(3)); // No such preset: ignored.
    rig.ui(UiIntent::ChangeInclineStep(1));
    let view = rig.view().settings;
    assert_eq!((view.incline_step, view.incline_step_preset), (21, -1));
    rig.ui(UiIntent::ChangeInclineStep(i32::MAX));
    let view = rig.view().settings;
    assert_eq!(view.incline_step, 30);
    assert!(view.incline_step_room.lower && !view.incline_step_room.raise);
    rig.ui(UiIntent::ChangeInclineStep(i32::MIN));
    let view = rig.view().settings;
    assert_eq!(view.incline_step, 1);
    assert!(!view.incline_step_room.lower && view.incline_step_room.raise);
}

#[test]
fn the_incline_step_limits_hold_at_load() {
    for (stored, loaded) in [(0, 1), (1, 1), (30, 30), (31, 30)] {
        let settings: Settings =
            serde_json::from_str(&format!(r#"{{"incline-step":{stored}}}"#)).unwrap();
        assert_eq!(settings.sanitized().incline_step, loaded, "{stored}");
    }
}
