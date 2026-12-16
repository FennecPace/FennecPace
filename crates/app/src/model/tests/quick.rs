//! Quick speed and incline buttons: the user's lists, their repair at load, the editor, and
//! that a tap stays a requested target (feature `quick-button-editor`).

use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::present::{QUICK_SPEED_REACHED_WITHIN, mark_quick};
use crate::model::quick::{DEFAULT_QUICK_INCLINES, DEFAULT_QUICK_SPEEDS, Edit, QuickAxis};
use crate::model::settings::Settings;
use crate::model::view::{QuickButton, QuickState};
use crate::model::{Command, SimOp, UiIntent};

fn with_lists(speeds: &[u16], inclines: &[i16], cap_speed: u16) -> Rig {
    let settings = Settings {
        quick_speeds: speeds.to_vec(),
        quick_inclines: inclines.to_vec(),
        cap_speed,
        cap_incline: 100,
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.advance(secs(2));
    rig
}

fn speed_goal(rig: &Rig) -> Option<u16> {
    rig.app.belt().view().speed_goal.map(|s| s.centi_kmh())
}

fn saved(rig: &Rig) -> Option<Settings> {
    rig.commands.iter().rev().find_map(|c| match c {
        Command::SaveSettings(s) => Some(s.clone()),
        _ => None,
    })
}

// --- load ---------------------------------------------------------------------------------

fn load(json: &str) -> Settings {
    serde_json::from_str::<Settings>(json)
        .expect("a settings file with a broken list still loads")
        .sanitized()
}

#[test]
fn a_file_without_the_lists_loads_today_s_buttons() {
    let s = load(r#"{"units":"metric","cap-speed":1200}"#);
    assert_eq!(s.quick_speeds, DEFAULT_QUICK_SPEEDS);
    assert_eq!(s.quick_inclines, DEFAULT_QUICK_INCLINES);
}

#[test]
fn stored_lists_round_trip() {
    let settings = Settings {
        quick_speeds: vec![550, 900, 1250],
        quick_inclines: vec![-50, 0, 25, 200],
        ..Settings::default()
    };
    let text = serde_json::to_string(&settings).expect("written");
    assert!(text.contains(r#""quick-speeds":[550,900,1250]"#), "{text}");
    assert_eq!(load(&text), settings);
}

#[test]
fn out_of_range_values_are_clamped_at_load() {
    let s = load(r#"{"quick-speeds":[0,99,1000,2501,65535],"quick-inclines":[-51,0,201,-32768]}"#);
    assert_eq!(s.quick_speeds, [100, 1000, 2500]);
    assert_eq!(s.quick_inclines, [-50, 0, 200]);
}

#[test]
fn off_step_values_are_snapped_at_load() {
    let s = load(r#"{"quick-speeds":[1004,1005,812.5],"quick-inclines":[12,13,-3]}"#);
    assert_eq!(s.quick_speeds, [810, 1000, 1010]);
    assert_eq!(s.quick_inclines, [-5, 10, 15]);
}

#[test]
fn duplicates_are_dropped_and_the_list_sorted_at_load() {
    let s = load(r#"{"quick-speeds":[1200,800,1200,600]}"#);
    assert_eq!(s.quick_speeds, [600, 800, 1200]);
}

#[test]
fn more_than_eight_keep_the_lowest_eight_at_load() {
    let s = load(r#"{"quick-speeds":[900,800,700,600,500,400,300,200,100]}"#);
    assert_eq!(s.quick_speeds, [100, 200, 300, 400, 500, 600, 700, 800]);
}

#[test]
fn fewer_than_three_fall_back_to_the_defaults_at_load() {
    let s = load(r#"{"quick-speeds":[800,800,1000],"quick-inclines":[]}"#);
    assert_eq!(s.quick_speeds, DEFAULT_QUICK_SPEEDS);
    assert_eq!(s.quick_inclines, DEFAULT_QUICK_INCLINES);
}

#[test]
fn entries_that_are_not_numbers_are_dropped_and_the_rest_of_the_file_kept() {
    let s = load(
        r#"{"cap-speed":1500,"quick-speeds":["fast",null,600,800,{"x":1},1000],"quick-inclines":"steep"}"#,
    );
    assert_eq!(s.cap_speed, 1500, "the file was not thrown away");
    assert_eq!(s.quick_speeds, [600, 800, 1000]);
    assert_eq!(s.quick_inclines, DEFAULT_QUICK_INCLINES, "not a list");
}

#[test]
fn settings_built_in_code_are_repaired_too() {
    let s = Settings {
        quick_speeds: vec![2600, 50, 1000, 1000],
        quick_inclines: vec![7, 0],
        ..Settings::default()
    }
    .sanitized();
    assert_eq!(s.quick_speeds, [100, 1000, 2500]);
    assert_eq!(s.quick_inclines, DEFAULT_QUICK_INCLINES);
}

// --- the run screen ---------------------------------------------------------------------------

#[test]
fn the_run_screen_shows_the_stored_lists_with_words_from_the_value() {
    let rig = with_lists(&[450, 1050, 1550], &[-50, 25, 200], 1200);
    let run = rig.view().run;
    let speeds: Vec<(i32, &str, bool)> = run
        .quick_speeds
        .iter()
        .map(|b| (b.value, b.label.as_str(), b.locked))
        .collect();
    assert_eq!(
        speeds,
        [
            (450, "walk", false),
            (1050, "steady", false),
            (1550, "hard", true)
        ]
    );
    let inclines: Vec<(i32, bool)> = run
        .quick_inclines
        .iter()
        .map(|b| (b.value, b.locked))
        .collect();
    assert_eq!(inclines, [(-50, false), (25, false), (200, true)]);
}

#[test]
fn the_stored_lists_are_used_and_the_old_editor_switch_does_nothing() {
    let mut rig = with_lists(&[450, 1050, 1150], &[0, 25, 50], 1200);
    // The feature is stable: its old flag key changes nothing.
    rig.ui(UiIntent::SetFeature(
        "quick-button-editor".to_owned(),
        false,
    ));
    let view = rig.view();
    let speeds: Vec<i32> = view.run.quick_speeds.iter().map(|b| b.value).collect();
    assert_eq!(speeds, [450, 1050, 1150]);
    rig.ui(UiIntent::QuickSpeed(1050));
    assert_eq!(speed_goal(&rig), Some(1050), "the tap still works");
}

// --- a tap ------------------------------------------------------------------------------------

#[test]
fn a_tap_is_the_same_request_as_any_speed_and_is_ramped() {
    let mut rig = with_lists(&[600, 1050, 1150], &[0, 25, 50], 1200);
    let before = rig.write_count();
    rig.ui(UiIntent::QuickSpeed(1050));
    rig.advance(secs(30));
    assert_eq!(rig.sim_target(), 1050);
    let speeds: Vec<u16> = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            fennecpace_ftms::codec::control_point::Request::SetTargetSpeed(v) => Some(*v),
            _ => None,
        })
        .collect();
    assert!(speeds.len() > 2, "ramped: {speeds:?}");
    rig.ui(UiIntent::QuickIncline(25));
    rig.advance(secs(10));
    assert_eq!(rig.view().run.targets.incline, 25);
}

#[test]
fn a_custom_25_kmh_button_above_a_12_kmh_cap_is_locked_and_its_tap_sends_nothing() {
    let mut rig = with_lists(&[600, 1000, 2500], &[0, 20, 50], 1200);
    let locked: Vec<i32> = rig
        .view()
        .run
        .quick_speeds
        .iter()
        .filter(|b| b.locked)
        .map(|b| b.value)
        .collect();
    assert_eq!(locked, [2500]);
    let before = rig.write_count();
    rig.ui(UiIntent::QuickSpeed(2500));
    rig.advance(secs(10));
    assert_eq!(speed_goal(&rig), None);
    assert!(rig.moving_writes_since(before).is_empty());
    assert!(rig.view().notices.toasts.is_empty(), "not even a toast");
}

#[test]
fn a_22_kmh_button_on_a_20_kmh_machine_is_locked_with_a_25_kmh_cap() {
    // The simulated machine's maximum is 20.0 km/h; the cap is lowered to it on connect, but
    // the lock follows the lower of the two in any case.
    let mut rig = with_lists(&[1000, 2000, 2200], &[0, 20, 50], 2500);
    let quick = rig.view().run.quick_speeds;
    let locked: Vec<(i32, bool)> = quick.iter().map(|b| (b.value, b.locked)).collect();
    assert_eq!(locked, [(1000, false), (2000, false), (2200, true)]);
    let before = rig.write_count();
    rig.ui(UiIntent::QuickSpeed(2200));
    rig.advance(secs(5));
    assert_eq!(speed_goal(&rig), None);
    assert!(rig.moving_writes_since(before).is_empty());
    // The machine's top speed itself is fine.
    rig.ui(UiIntent::QuickSpeed(2000));
    assert_eq!(speed_goal(&rig), Some(2000));
}

#[test]
fn a_locked_incline_button_sends_nothing() {
    let mut rig = with_lists(&[600, 800, 1000], &[0, 50, 150], 1200);
    let before = rig.write_count();
    // Cap 10 %.
    rig.ui(UiIntent::QuickIncline(150));
    rig.advance(secs(5));
    assert!(rig.moving_writes_since(before).is_empty());
    assert_eq!(rig.app.belt().view().incline_goal, None);
}

#[test]
fn a_value_that_is_not_a_button_sends_nothing() {
    let mut rig = with_lists(&[600, 800, 1000], &[0, 20, 50], 1200);
    rig.ui(UiIntent::QuickSpeed(900));
    rig.ui(UiIntent::QuickIncline(30));
    assert_eq!(speed_goal(&rig), None);
    assert_eq!(rig.app.belt().view().incline_goal, None);
}

#[test]
fn a_tap_outside_a_run_sends_nothing() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::QuickSpeed(800));
    assert_eq!(speed_goal(&rig), None);
}

// --- the requested and reached states ------------------------------------------------------

const SPEEDS: [u16; 6] = [400, 600, 800, 1000, 1200, 1400];
const INCLINES: [i16; 3] = [0, 20, 50];

/// A free run with the belt going, cap 12.0 km/h (the 14 button locked) and 10 %.
fn state_rig() -> Rig {
    with_lists(&SPEEDS, &INCLINES, 1200)
}

/// The marked speed buttons, `(value, state)`.
fn speed_marks(rig: &Rig) -> Vec<(i32, QuickState)> {
    rig.view()
        .run
        .quick_speeds
        .iter()
        .filter(|b| b.state != QuickState::None)
        .map(|b| (b.value, b.state))
        .collect()
}

fn incline_marks(rig: &Rig) -> Vec<(i32, QuickState)> {
    rig.view()
        .run
        .quick_inclines
        .iter()
        .filter(|b| b.state != QuickState::None)
        .map(|b| (b.value, b.state))
        .collect()
}

/// Advances in 100 ms steps until the speed goal is reached, checking every step.
fn ramp_until_reached(rig: &mut Rig, value: i32, limit: u32) {
    for _ in 0..limit {
        let marks = speed_marks(rig);
        if marks == [(value, QuickState::Reached)] {
            return;
        }
        assert_eq!(
            marks,
            [(value, QuickState::Requested)],
            "only the goal, never a value passed"
        );
        rig.advance(std::time::Duration::from_millis(100));
    }
    panic!("{value} not reached: {:?}", speed_marks(rig));
}

#[test]
fn reached_starts_one_step_inside_the_tolerance() {
    let button = |value| QuickButton {
        value,
        ..QuickButton::default()
    };
    let state = |heading, measured, within| {
        let mut buttons = [button(1000)];
        mark_quick(&mut buttons, heading, measured, within);
        buttons[0].state
    };
    let w = QUICK_SPEED_REACHED_WITHIN;
    // Settled on 10.0: 9.91 and 10.09 are there, 9.90 and 10.10 are not yet.
    assert_eq!(
        state(Some((1000, true)), 1000 - (w - 1), w),
        QuickState::Reached
    );
    assert_eq!(
        state(Some((1000, true)), 1000 + (w - 1), w),
        QuickState::Reached
    );
    assert_eq!(
        state(Some((1000, true)), 1000 - w, w),
        QuickState::Requested
    );
    assert_eq!(
        state(Some((1000, true)), 1000 + w, w),
        QuickState::Requested
    );
    // Still ramping: requested even when the measured speed is exactly there.
    assert_eq!(state(Some((1000, false)), 1000, w), QuickState::Requested);
    // Another goal, or none: nothing.
    assert_eq!(state(Some((1010, true)), 1000, w), QuickState::None);
    assert_eq!(state(None, 1000, w), QuickState::None);
    // A locked button is never marked.
    let mut locked = [QuickButton {
        locked: true,
        ..button(1000)
    }];
    mark_quick(&mut locked, Some((1000, true)), 1000, w);
    assert_eq!(locked[0].state, QuickState::None);
}

#[test]
fn an_accepted_tap_is_requested_at_once_and_reached_when_the_belt_is_there() {
    let mut rig = state_rig();
    assert_eq!(
        speed_marks(&rig),
        [],
        "the console start speed is no button"
    );
    rig.ui(UiIntent::QuickSpeed(1000));
    assert_eq!(speed_marks(&rig), [(1000, QuickState::Requested)]);
    ramp_until_reached(&mut rig, 1000, 400);
    let view = rig.view().run;
    assert!(view.telemetry.speed.abs_diff(1000) < 10);
    assert_eq!(
        (view.targets.speed, view.targets.speed_pending),
        (1000, false)
    );
}

#[test]
fn values_passed_on_a_ramp_down_are_never_marked() {
    let mut rig = state_rig();
    rig.ui(UiIntent::QuickSpeed(1200));
    ramp_until_reached(&mut rig, 1200, 400);
    // 12 down to 4 passes 10, 8 and 6: only 4 is marked all the way.
    rig.ui(UiIntent::QuickSpeed(400));
    ramp_until_reached(&mut rig, 400, 400);
}

#[test]
fn a_clamped_request_marks_the_button_of_the_clamped_value() {
    let mut rig = state_rig();
    // 14.0 is above the 12.0 cap: the controller heads for 12.0.
    rig.ui(UiIntent::RequestSpeed(1400));
    assert_eq!(speed_goal(&rig), Some(1200));
    assert_eq!(speed_marks(&rig), [(1200, QuickState::Requested)]);
    ramp_until_reached(&mut rig, 1200, 400);
}

#[test]
fn a_refused_tap_on_a_locked_button_marks_nothing() {
    let mut rig = state_rig();
    rig.ui(UiIntent::QuickSpeed(800));
    ramp_until_reached(&mut rig, 800, 400);
    rig.ui(UiIntent::QuickSpeed(1400));
    assert_eq!(speed_goal(&rig), None);
    assert_eq!(
        speed_marks(&rig),
        [(800, QuickState::Reached)],
        "the belt stays at 8, the 14 is not claimed"
    );
}

#[test]
fn no_button_is_marked_while_the_link_is_down() {
    let mut rig = state_rig();
    rig.ui(UiIntent::QuickSpeed(800));
    ramp_until_reached(&mut rig, 800, 400);
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    assert!(!rig.view().run.telemetry.live);
    assert_eq!(speed_marks(&rig), []);
    rig.ui(UiIntent::QuickSpeed(1000));
    assert_eq!(
        speed_marks(&rig),
        [],
        "a tap without a link is not shown as requested"
    );
    assert_eq!(incline_marks(&rig), []);
}

#[test]
fn no_button_is_marked_while_the_reconnect_gate_is_closed() {
    let mut rig = state_rig();
    rig.ui(UiIntent::QuickSpeed(800));
    ramp_until_reached(&mut rig, 800, 400);
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    // Somebody changes the speed meanwhile, so the run does not carry on by itself.
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(1));
    assert!(rig.view().notices.reconnect.visible);
    rig.ui(UiIntent::QuickSpeed(1000));
    assert_eq!(speed_goal(&rig), None, "refused by the gate");
    assert_eq!(speed_marks(&rig), []);
    // Declined: the gate opens. The controller dropped its targets with the link, so nothing
    // is claimed until a new request.
    rig.ui(UiIntent::KeepBeltAsIs);
    rig.advance(secs(2));
    assert_eq!(speed_marks(&rig), []);
    rig.ui(UiIntent::QuickSpeed(1000));
    assert_eq!(speed_marks(&rig), [(1000, QuickState::Requested)]);
}

#[test]
fn a_target_that_matches_no_button_marks_none() {
    let mut rig = state_rig();
    rig.ui(UiIntent::RequestSpeed(900));
    assert_eq!(speed_marks(&rig), []);
    rig.advance(secs(30));
    assert_eq!(rig.view().run.targets.speed, 900);
    assert_eq!(speed_marks(&rig), []);
    // One fine step from 9.9 lands on a button: 10.0.
    rig.ui(UiIntent::RequestSpeed(990));
    rig.advance(secs(10));
    assert_eq!(speed_marks(&rig), []);
    rig.ui(UiIntent::RequestSpeedDelta(10));
    assert_eq!(speed_marks(&rig), [(1000, QuickState::Requested)]);
}

#[test]
fn a_new_goal_mid_ramp_replaces_the_requested_button() {
    let mut rig = state_rig();
    rig.ui(UiIntent::QuickSpeed(1200));
    rig.advance(secs(2));
    assert_eq!(speed_marks(&rig), [(1200, QuickState::Requested)]);
    rig.ui(UiIntent::QuickSpeed(600));
    assert_eq!(speed_marks(&rig), [(600, QuickState::Requested)]);
    ramp_until_reached(&mut rig, 600, 400);
}

#[test]
fn stop_and_pause_clear_the_marks() {
    let mut rig = state_rig();
    rig.ui(UiIntent::ChangeGentleStopSpeed(100));
    rig.ui(UiIntent::QuickSpeed(800));
    ramp_until_reached(&mut rig, 800, 400);
    rig.ui(UiIntent::Pause);
    rig.advance(secs(1));
    assert_eq!(speed_marks(&rig), []);
    rig.ui(UiIntent::Resume);
    rig.advance(secs(20));
    rig.ui(UiIntent::QuickSpeed(800));
    ramp_until_reached(&mut rig, 800, 400);
    // The gentle stop heads for 4.0 km/h; "4" is not claimed as the user's target.
    rig.ui(UiIntent::Stop);
    rig.advance(std::time::Duration::from_millis(300));
    assert_eq!(speed_marks(&rig), []);
}

#[test]
fn a_workout_step_target_marks_its_button_and_a_step_off_the_list_none() {
    let settings = Settings {
        quick_speeds: SPEEDS.to_vec(),
        quick_inclines: INCLINES.to_vec(),
        cap_speed: 1200,
        cap_incline: 100,
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::PasteApply("1:00@8kmh + 5:00@9kmh".to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    assert_eq!(
        speed_marks(&rig),
        [],
        "nothing before the start confirmation"
    );
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(std::time::Duration::from_millis(100));
    assert_eq!(speed_marks(&rig), [(800, QuickState::Requested)]);
    ramp_until_reached(&mut rig, 800, 400);
    rig.advance(secs(70));
    let belt = rig.app.belt().view();
    let heading = belt.speed_goal.or(belt.speed).map(|s| s.centi_kmh());
    assert_eq!(
        heading,
        Some(900),
        "the second step, 9.0 km/h, is no button"
    );
    assert_eq!(speed_marks(&rig), []);
}

#[test]
fn an_incline_tap_is_requested_then_reached_and_can_be_replaced() {
    let mut rig = state_rig();
    rig.ui(UiIntent::QuickIncline(50));
    assert_eq!(incline_marks(&rig), [(50, QuickState::Requested)]);
    rig.advance(std::time::Duration::from_millis(500));
    rig.ui(UiIntent::QuickIncline(20));
    assert_eq!(incline_marks(&rig), [(20, QuickState::Requested)]);
    rig.advance(secs(30));
    assert_eq!(incline_marks(&rig), [(20, QuickState::Reached)]);
    // Above the 10 % cap: clamped to 10.0, which is no button.
    rig.ui(UiIntent::RequestIncline(150));
    assert_eq!(incline_marks(&rig), []);
}

// --- the editor -------------------------------------------------------------------------------

#[test]
fn the_editor_changes_and_stores_a_list() {
    let mut rig = Rig::new(SimConfig::full_control());
    let view = rig.view().settings;
    assert!(view.quick_speed_edit.is_default);
    assert!(view.quick_speed_edit.can_add, "seven of eight");
    // 10.0 km/h up two steps: 10.2.
    rig.ui(UiIntent::QuickSelect(QuickAxis::Speed, 3));
    rig.ui(UiIntent::QuickEdit(QuickAxis::Speed, Edit::Step(2)));
    let stored = saved(&rig).expect("stored");
    assert_eq!(stored.quick_speeds, [400, 600, 800, 1020, 1200, 1400, 1600]);
    assert_eq!(rig.view().settings.quick_speed_edit.selected, 3);
    assert!(!rig.view().settings.quick_speed_edit.is_default);
    // Add: 10.3, then the list is full.
    rig.ui(UiIntent::QuickEdit(QuickAxis::Speed, Edit::Add));
    let view = rig.view();
    let values: Vec<i32> = view.run.quick_speeds.iter().map(|b| b.value).collect();
    assert_eq!(values, [400, 600, 800, 1020, 1030, 1200, 1400, 1600]);
    assert_eq!(view.settings.quick_speed_edit.selected, 4);
    assert!(!view.settings.quick_speed_edit.can_add);
    // Reset.
    rig.ui(UiIntent::QuickEdit(QuickAxis::Speed, Edit::Reset));
    assert_eq!(
        saved(&rig).expect("stored").quick_speeds,
        DEFAULT_QUICK_SPEEDS
    );
}

#[test]
fn the_editor_stops_at_three_buttons() {
    let mut rig = Rig::with(
        Settings {
            quick_inclines: vec![0, 10, 20, 30],
            ..Settings::default()
        },
        None,
        SimConfig::full_control(),
    );
    rig.ui(UiIntent::QuickEdit(QuickAxis::Incline, Edit::Remove));
    assert_eq!(rig.app.settings().quick_inclines, [10, 20, 30]);
    assert!(!rig.view().settings.quick_incline_edit.can_remove);
    let saves = rig.commands.len();
    rig.ui(UiIntent::QuickEdit(QuickAxis::Incline, Edit::Remove));
    assert_eq!(rig.app.settings().quick_inclines, [10, 20, 30]);
    assert_eq!(rig.commands.len(), saves, "nothing stored");
}

#[test]
fn the_editor_has_no_switch_and_always_works() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetFeature(
        "quick-button-editor".to_owned(),
        false,
    ));
    rig.ui(UiIntent::QuickEdit(QuickAxis::Speed, Edit::Remove));
    assert_eq!(
        rig.app.settings().quick_speeds.len(),
        DEFAULT_QUICK_SPEEDS.len() - 1
    );
}

#[test]
fn a_selection_outside_the_list_is_ignored() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::QuickSelect(QuickAxis::Speed, 2));
    for index in [7, -1, i32::MAX, i32::MIN] {
        rig.ui(UiIntent::QuickSelect(QuickAxis::Speed, index));
        assert_eq!(rig.view().settings.quick_speed_edit.selected, 2, "{index}");
    }
}

#[test]
fn an_edited_button_above_the_cap_is_locked_at_once() {
    let mut rig = Rig::new(SimConfig::full_control());
    // 12.0 km/h is the default cap; the 12.0 button up one step is 12.1.
    rig.ui(UiIntent::QuickSelect(QuickAxis::Speed, 4));
    rig.ui(UiIntent::QuickEdit(QuickAxis::Speed, Edit::Step(1)));
    let quick = rig.view().run.quick_speeds;
    let button = quick.iter().find(|b| b.value == 1210).expect("edited");
    assert!(button.locked);
}
