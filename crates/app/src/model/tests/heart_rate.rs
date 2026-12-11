//! Heart rate from the treadmill: telemetry, chart, history, and the zones with their switch in
//! the Heart rate panel of Settings (on by default; in use only with heart-rate sensors on).

use fennecpace_sim::{HR_REST, SimConfig};

use super::{Rig, running_free, secs};
use crate::model::settings::Settings;
use crate::model::types::{Command, SettingKey, SimOp, UiIntent};
use crate::model::zones::HrZones;

const BOTH: &str = "simulated-treadmill,heart-rate-zones";

/// A free run at 10 km/h and 2 % with the zones on (the default; the old flag key in the
/// environment changes nothing).
fn running_with_zones() -> Rig {
    let mut rig = Rig::with(Settings::default(), Some(BOTH), SimConfig::full_control());
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.ui(UiIntent::RequestIncline(20));
    rig.advance(secs(30));
    rig
}

/// A free run at 10 km/h with the zones switched off in the settings.
fn running_without_zones() -> Rig {
    let settings = Settings {
        heart_rate_zones: false,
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
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    rig
}

/// Stops the run and waits until it is in the history.
fn finish(rig: &mut Rig) {
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    assert!(rig.view().history.runs.len() == 1, "the run was saved");
}

#[test]
fn the_simulated_heart_rate_rises_with_the_run_and_reaches_the_chart() {
    let mut rig = running_free();
    let early = rig.view().run.telemetry.heart_rate;
    rig.advance(secs(90));
    let view = rig.view();
    let late = view.run.telemetry.heart_rate;
    assert!(
        early > i32::from(HR_REST) && late > early,
        "{early} -> {late}"
    );
    assert_eq!(view.connection.heart_rate, late);
    assert!(view.run.chart_has_hr);
    let last = view.run.chart.last().unwrap();
    assert!((last.heart_rate - late).abs() <= 2, "{last:?} vs {late}");
}

#[test]
fn stale_data_drops_the_heart_rate_instead_of_holding_it() {
    let mut rig = running_free();
    assert!(rig.view().run.telemetry.heart_rate > 0);
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(6));
    let view = rig.view();
    assert_eq!(
        view.run.telemetry.heart_rate, 0,
        "no reading, not the last one"
    );
    assert_eq!(view.connection.heart_rate, 0);
    assert_eq!(view.run.telemetry.hr_zone, 0);
}

#[test]
fn the_current_zone_shows_only_with_zones_on() {
    let rig = running_without_zones();
    let view = rig.view();
    assert!(view.run.telemetry.heart_rate > 0);
    assert_eq!(view.run.telemetry.hr_zone, 0, "zones off");
    assert!(!view.settings.hr_zones_enabled);

    let rig = running_with_zones();
    let view = rig.view();
    let bpm = u16::try_from(view.run.telemetry.heart_rate).unwrap();
    let expected = HrZones::default()
        .zone_of(bpm)
        .map_or(0, |z| i32::try_from(z).unwrap());
    assert!(view.settings.hr_zones_enabled);
    assert_eq!(view.run.telemetry.hr_zone, expected);
}

#[test]
fn history_detail_has_the_heart_rate_chart_laps_and_time_in_zones() {
    let mut rig = running_with_zones();
    rig.advance(secs(60));
    rig.ui(UiIntent::Lap);
    rig.advance(secs(30));
    finish(&mut rig);
    let history = rig.view().history;
    let detail = &history.detail;
    assert!(history.runs[0].avg_hr > 0);
    assert_eq!(history.runs[0].avg_hr, detail.avg_hr);
    assert!(detail.max_hr >= detail.avg_hr);
    assert!(detail.chart.iter().any(|p| p.heart_rate > 0));
    assert!(detail.chart.len() <= crate::model::chart::MAX_CHART_POINTS);
    assert_eq!(detail.max_speed, 1000);
    assert_eq!(detail.max_incline, 20);
    assert_eq!(
        detail.markers.first().map(|m| m.label.as_str()),
        Some("Lap 1")
    );
    assert!(
        detail.laps.iter().all(|l| l.avg_hr > 0),
        "{:?}",
        detail.laps
    );
    assert_eq!(detail.zone_times.len(), 5);
    let zone_time: i32 = detail.zone_times.iter().map(|z| z.time_s).sum();
    assert!(zone_time > 0 && zone_time <= detail.duration_s + 1);
    assert!(detail.zone_times.iter().map(|z| z.share).sum::<i32>() <= 1001);
}

#[test]
fn history_has_no_time_in_zones_with_zones_off() {
    let mut rig = running_without_zones();
    finish(&mut rig);
    let detail = rig.view().history.detail;
    assert!(detail.max_hr > 0);
    assert!(detail.zone_times.is_empty());
}

#[test]
fn zone_settings_change_view_and_are_saved() {
    let mut rig = Rig::with(Settings::default(), Some(BOTH), SimConfig::full_control());
    let view = rig.view().settings;
    assert_eq!(view.hr_max, 190);
    assert_eq!(view.hr_zones.len(), 5);
    assert_eq!((view.hr_zones[0].low, view.hr_zones[4].high), (95, 190));

    rig.ui(UiIntent::ChangeHrMax(10));
    assert_eq!(rig.view().settings.hr_max, 200);
    assert_eq!(rig.view().settings.hr_zones[4].high, 200);
    assert!(matches!(
        rig.commands.last(),
        Some(Command::SaveSettings(s)) if s.hr_zones.max == 200
    ));

    rig.ui(UiIntent::ChangeHrZoneUpper(3, -5));
    let zones = rig.view().settings.hr_zones;
    assert_eq!((zones[2].high, zones[3].low), (154, 155));
    assert!(rig.app.settings().hr_zones.custom.is_some());

    rig.ui(UiIntent::ResetHrZones);
    assert_eq!(
        rig.app.settings().hr_zones,
        HrZones {
            max: 200,
            custom: None
        }
    );
}

#[test]
fn a_change_at_a_limit_is_not_saved_again() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ChangeHrMax(1000));
    assert_eq!(rig.view().settings.hr_max, 230);
    let saves = rig.commands.len();
    rig.ui(UiIntent::ChangeHrMax(1));
    assert_eq!(rig.view().settings.hr_max, 230);
    assert_eq!(rig.commands.len(), saves, "nothing changed, nothing saved");
}

#[test]
fn zones_are_on_by_default() {
    let rig = running_free();
    let view = rig.view();
    assert!(view.settings.hr_zones_enabled);
    assert!(view.run.telemetry.hr_zone > 0);
}

// --- the switches in the Heart rate panel -----------------------------------------------------

#[test]
fn zones_need_heart_rate_sensors_on() {
    let mut rig = running_with_zones();
    assert!(rig.view().run.telemetry.hr_zone > 0);
    rig.ui(UiIntent::SetOption(SettingKey::HeartRateSensors, false));
    let view = rig.view();
    assert!(!view.settings.heart_rate_sensors);
    assert!(
        view.settings.heart_rate_zones,
        "the zones' own choice is kept"
    );
    assert!(!view.settings.hr_zones_enabled, "but they are out of use");
    assert_eq!(view.run.telemetry.hr_zone, 0);
    assert!(
        view.run.telemetry.heart_rate > 0,
        "the treadmill's reading stays"
    );
    // Back on: the zones come back with them.
    rig.ui(UiIntent::SetOption(SettingKey::HeartRateSensors, true));
    assert!(rig.view().settings.hr_zones_enabled);
    assert!(rig.view().run.telemetry.hr_zone > 0);
}

#[test]
fn zones_cannot_be_switched_on_while_sensors_are_off() {
    let settings = Settings {
        heart_rate_sensors: false,
        heart_rate_zones: false,
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    let from = rig.commands.len();
    rig.ui(UiIntent::SetOption(SettingKey::HeartRateZones, true));
    assert!(!rig.app.settings().heart_rate_zones, "refused");
    assert_eq!(rig.commands.len(), from, "nothing stored");
    // Off is always possible.
    rig.ui(UiIntent::SetOption(SettingKey::HeartRateSensors, true));
    rig.ui(UiIntent::SetOption(SettingKey::HeartRateZones, true));
    assert!(rig.view().settings.hr_zones_enabled);
    rig.ui(UiIntent::SetOption(SettingKey::HeartRateZones, false));
    assert!(!rig.view().settings.hr_zones_enabled);
    assert!(rig.commands.iter().any(
        |c| matches!(c, Command::SaveSettings(s) if s.heart_rate_sensors && !s.heart_rate_zones)
    ));
}

#[test]
fn the_old_flag_keys_switch_nothing() {
    let mut rig = running_with_zones();
    rig.ui(UiIntent::SetFeature("heart-rate-zones".to_owned(), false));
    rig.ui(UiIntent::SetFeature("heart-rate-sensor".to_owned(), false));
    let view = rig.view();
    assert!(view.settings.hr_zones_enabled);
    assert!(view.connection.hr_sensors_enabled);
}

/// Safety tripwire: the heart-rate switches never reach the belt: the controller's
/// configuration and caps are the same whatever they are.
#[test]
fn tripwire_heart_rate_switches_never_change_the_belt_configuration() {
    let base = Settings::default();
    for (sensors, zones) in [(false, false), (false, true), (true, false), (true, true)] {
        let s = Settings {
            heart_rate_sensors: sensors,
            heart_rate_zones: zones,
            ..base.clone()
        };
        assert_eq!(s.control_config(), base.control_config());
        assert_eq!(s.caps(), base.caps());
    }
}
