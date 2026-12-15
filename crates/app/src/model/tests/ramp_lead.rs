//! The ramp lead behind the "Ramp lead" setting (Settings, Treadmill tab): speed rises begin
//! before the step boundary so the belt is at pace when the step starts.

use std::time::Duration;

use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::settings::Settings;
use crate::model::{SimOp, UiIntent};

/// 8 km/h for 2:00, then 12 km/h (the default cap) for 2:00.
const WORKOUT: &str = "2:00@8kmh + 2:00@12kmh";

/// Connected, belt running, the workout confirmed and running its first step at 8 km/h.
fn running(lead: bool) -> Rig {
    let settings = Settings {
        ramp_lead: lead,
        ..super::rig_settings()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::PasteApply(WORKOUT.to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(60));
    assert_eq!(rig.view().run.workout.step_index, 0);
    assert_eq!(rig.sim_target(), 800);
    rig
}

fn speeds(writes: &[Request]) -> Vec<u16> {
    writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(v) => Some(*v),
            _ => None,
        })
        .collect()
}

/// Advances in 100 ms steps while the first step lasts; returns the speeds written in it.
fn speeds_in_first_step(rig: &mut Rig) -> Vec<u16> {
    let before = rig.write_count();
    for _ in 0..1200 {
        if rig.view().run.workout.step_index != 0 {
            break;
        }
        let count = rig.write_count();
        rig.advance(Duration::from_millis(100));
        if rig.view().run.workout.step_index != 0 {
            // Whatever was written in the tick that crossed the boundary belongs to step 2.
            return speeds(rig.writes.get(before..count).unwrap_or(&[]));
        }
    }
    speeds(rig.writes_since(before))
}

#[test]
fn flag_off_writes_no_speed_before_the_step_boundary() {
    let mut rig = running(false);
    assert!(speeds_in_first_step(&mut rig).is_empty());
    rig.advance(secs(30));
    assert_eq!(rig.sim_target(), 1200);
}

#[test]
fn flag_on_starts_the_rise_before_the_boundary_and_never_above_the_cap() {
    let mut rig = running(true);
    let early = speeds_in_first_step(&mut rig);
    assert!(early.iter().any(|&v| v > 800), "{early:?}");
    let before = rig.write_count();
    rig.advance(secs(30));
    let all: Vec<u16> = early
        .iter()
        .copied()
        .chain(speeds(rig.writes_since(before)))
        .collect();
    assert!(all.iter().all(|&v| v <= 1200), "{all:?}");
    assert_eq!(rig.sim_target(), 1200);
}

#[test]
fn link_loss_during_a_lead_proposes_the_step_speed_after_reconnect() {
    let mut rig = running(true);
    // Into the lead: a speed above the step's 8 km/h has been written.
    let before = rig.write_count();
    while speeds(rig.writes_since(before)).iter().all(|&v| v <= 800) {
        assert_eq!(
            rig.view().run.workout.step_index,
            0,
            "no lead before the boundary"
        );
        rig.advance(Duration::from_millis(100));
    }
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    // Somebody changes the speed meanwhile, so the run does not carry on by itself.
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-200)));
    rig.advance(Duration::from_millis(900));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(1));
    let sheet = rig.view().notices.reconnect;
    assert!(sheet.visible);
    assert_eq!(sheet.step_speed, 800);
    let proposed: Vec<i32> = sheet
        .writes
        .iter()
        .filter(|w| w.target == crate::model::view::TargetKind::Speed)
        .map(|w| w.to)
        .collect();
    assert!(proposed.iter().all(|&v| v == 800), "{proposed:?}");
    // Resumed: the lead stays cancelled for this boundary, the next step ramps from its start.
    rig.ui(UiIntent::SendAndResume);
    let rest = speeds_in_first_step(&mut rig);
    assert!(rest.iter().all(|&v| v <= 800), "{rest:?}");
}

#[test]
fn flag_changes_neither_the_cap_nor_the_start_confirmation() {
    for lead in [false, true] {
        let settings = Settings {
            ramp_lead: lead,
            ..super::rig_settings()
        };
        let mut rig = Rig::with(
            settings,
            Some("simulated-treadmill"),
            SimConfig::full_control(),
        );
        rig.connect();
        rig.start_belt();
        rig.ui(UiIntent::PasteApply(WORKOUT.to_owned()));
        rig.ui(UiIntent::SaveWorkout);
        rig.ui(UiIntent::StartSelected);
        let before = rig.write_count();
        rig.advance(secs(150));
        // Not confirmed: nothing moves the belt, lead or not.
        assert!(rig.view().notices.start_confirm.visible, "lead {lead}");
        assert!(rig.moving_writes_since(before).is_empty(), "lead {lead}");
        assert_eq!(rig.view().settings.cap_speed, 1200, "lead {lead}");
    }
}
