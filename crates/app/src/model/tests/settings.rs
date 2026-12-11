//! Settings and feature flags in the model.

use fennecpace_core::units::Distance;
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::settings::{DEFAULT_RAMP_RATE, RAMP_RATE_RANGE, RampPreset, Settings};
use crate::model::{AutoLapChoice, Command, Density, UiIntent};

#[test]
fn simulator_entry_needs_the_feature_flag() {
    let mut rig = Rig::with(Settings::default(), None, SimConfig::full_control());
    assert!(!rig.view().connection.simulator_enabled);
    rig.ui(UiIntent::ConnectSimulator);
    assert!(rig.commands.is_empty(), "no entry, no connect");
    rig.ui(UiIntent::SetFeature("simulated-treadmill".to_owned(), true));
    assert!(rig.view().connection.simulator_enabled);
    assert!(rig.view().settings.features[0].enabled);
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::SaveSettings(s) if s.features == ["simulated-treadmill"]
    )));
}

#[test]
fn environment_override_enables_without_storing() {
    let mut rig = Rig::with(
        Settings::default(),
        Some(" simulated-treadmill ,nope"),
        SimConfig::full_control(),
    );
    assert!(rig.view().connection.simulator_enabled);
    assert!(rig.app.settings().features.is_empty());
    rig.ui(UiIntent::ConnectSimulator);
    assert!(matches!(rig.commands.first(), Some(Command::Connect(_))));
}

#[test]
fn unknown_feature_key_is_ignored() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetFeature("no-such-feature".to_owned(), true));
    assert!(rig.commands.is_empty());
}

#[test]
fn speed_cap_never_goes_above_the_machine_maximum() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::ChangeCapSpeed(i32::MAX));
    assert_eq!(rig.view().settings.cap_speed, 2000);
    rig.ui(UiIntent::ChangeCapSpeed(i32::MIN));
    // Not below the machine minimum either: a cap below it would block every speed write.
    assert_eq!(rig.view().settings.cap_speed, 100);
}

#[test]
fn stored_cap_above_the_machine_is_lowered_on_connect() {
    let settings = Settings {
        cap_speed: 2500,
        cap_incline: 400,
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    let view = rig.view().settings;
    assert_eq!((view.cap_speed, view.cap_incline), (2000, 150));
}

#[test]
fn incline_cap_stays_in_range() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ChangeCapIncline(-5000));
    assert_eq!(rig.view().settings.cap_incline, 0);
}

#[test]
fn ramp_rate_defaults_to_one_km_h_per_second() {
    let rig = Rig::new(SimConfig::full_control());
    let view = rig.view();
    assert_eq!(view.settings.ramp_rate, 100);
    assert_eq!(view.run.ramp_rate, 100);
}

#[test]
fn default_ramp_rate_is_the_normal_preset() {
    assert_eq!(RampPreset::Normal.rate(), DEFAULT_RAMP_RATE);
    assert_eq!(
        Rig::new(SimConfig::full_control())
            .view()
            .settings
            .ramp_preset,
        1
    );
}

#[test]
fn every_ramp_preset_sets_its_rate_on_the_setting_and_the_controller() {
    let mut rig = Rig::new(SimConfig::full_control());
    for (index, rate) in [(0, 50), (1, 100), (2, 200)] {
        rig.ui(UiIntent::SetRampPreset(index));
        let view = rig.view();
        assert_eq!(view.settings.ramp_rate, rate);
        assert_eq!(view.settings.ramp_preset, index);
        assert_eq!(view.run.ramp_rate, rate);
    }
}

#[test]
fn ramp_presets_lie_within_the_ramp_rate_range() {
    for preset in RampPreset::ALL {
        let rate = preset.rate();
        assert!((RAMP_RATE_RANGE.0..=RAMP_RATE_RANGE.1).contains(&rate));
    }
}

#[test]
fn unknown_ramp_preset_is_ignored() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::SetRampPreset(2));
    let saves = rig
        .commands
        .iter()
        .filter(|c| matches!(c, Command::SaveSettings(_)))
        .count();
    // One past the last, below the first, and the extremes.
    for index in [3, -1, i32::MAX, i32::MIN] {
        rig.ui(UiIntent::SetRampPreset(index));
        assert_eq!(rig.view().settings.ramp_rate, 200, "{index}");
        assert_eq!(rig.view().run.ramp_rate, 200, "{index}");
    }
    let after = rig
        .commands
        .iter()
        .filter(|c| matches!(c, Command::SaveSettings(_)))
        .count();
    assert_eq!(after, saves, "nothing stored");
}

#[test]
fn custom_ramp_rate_selects_no_preset_until_one_is_picked() {
    let mut rig = Rig::with(
        Settings {
            ramp_rate: 150,
            ..Settings::default()
        },
        None,
        SimConfig::full_control(),
    );
    let view = rig.view();
    assert_eq!(
        (view.settings.ramp_rate, view.settings.ramp_preset),
        (150, -1)
    );
    assert_eq!(view.run.ramp_rate, 150, "a custom rate is still used");
    rig.ui(UiIntent::SetRampPreset(0));
    assert_eq!(rig.view().settings.ramp_preset, 0);
    assert_eq!(rig.view().settings.ramp_rate, 50);
}

#[test]
fn ramp_preset_index_of_a_rate_is_exact() {
    assert_eq!(RampPreset::index_of_rate(50), Some(0));
    assert_eq!(RampPreset::index_of_rate(49), None);
    assert_eq!(RampPreset::index_of_rate(51), None);
    assert_eq!(RampPreset::index_of_rate(200), Some(2));
    assert_eq!(RampPreset::index_of_rate(0), None);
    assert_eq!(RampPreset::index_of_rate(u16::MAX), None);
}

#[test]
fn ramp_rate_is_sanitized_on_load() {
    let low = Settings {
        ramp_rate: 0,
        ..Settings::default()
    };
    let high = Settings {
        ramp_rate: u16::MAX,
        ..Settings::default()
    };
    assert_eq!(low.sanitized().ramp_rate, 20);
    assert_eq!(high.sanitized().ramp_rate, 300);
    let rig = Rig::with(
        Settings {
            ramp_rate: 5,
            ..Settings::default()
        },
        None,
        SimConfig::full_control(),
    );
    assert_eq!(
        rig.view().run.ramp_rate,
        20,
        "the controller gets the sanitized rate"
    );
}

#[test]
fn ramp_rate_change_is_saved_and_applied_at_once_without_a_treadmill() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetRampPreset(2));
    let view = rig.view();
    assert_eq!(view.settings.ramp_rate, 200);
    assert_eq!(view.run.ramp_rate, 200, "the idle controller was rebuilt");
    assert!(view.notices.toasts.is_empty());
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::SaveSettings(s) if s.ramp_rate == 200
    )));
}

/// The speed targets written since `from`.
fn speed_writes(rig: &Rig, from: usize) -> Vec<u16> {
    rig.writes_since(from)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(v) => Some(*v),
            _ => None,
        })
        .collect()
}

#[test]
fn ramp_rate_change_mid_run_applies_to_the_next_write_without_a_jump() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let start = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(3));
    let at_change = rig.write_count();
    let before = speed_writes(&rig, start);
    assert!(before.len() >= 2, "{before:?}");
    assert!(before.windows(2).all(|w| w[1] - w[0] <= 100), "{before:?}");

    rig.ui(UiIntent::SetRampPreset(2));
    let view = rig.view();
    assert_eq!(
        view.run.ramp_rate, 200,
        "the live controller takes it at once"
    );
    assert!(view.notices.toasts.is_empty(), "nothing to announce");
    rig.advance(secs(30));
    // From the target the machine holds, in steps of at most 2.0 km/h: no jump.
    let after = speed_writes(&rig, at_change);
    let mut from = before.last().copied().into_iter().collect::<Vec<_>>();
    from.extend(&after);
    assert!(from.windows(2).all(|w| w[1] - w[0] <= 200), "{from:?}");
    assert!(from.windows(2).any(|w| w[1] - w[0] > 100), "{from:?}");
    assert_eq!(after.last(), Some(&1200));
}

#[test]
fn ramp_rate_change_survives_a_reconnect() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::SetRampPreset(2));
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    rig.connect();
    assert_eq!(rig.view().run.ramp_rate, 200);
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let before = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(30));
    let speeds = speed_writes(&rig, before);
    assert!(speeds.windows(2).all(|w| w[1] - w[0] <= 200), "{speeds:?}");
    assert!(speeds.windows(2).any(|w| w[1] - w[0] > 100), "{speeds:?}");
    assert_eq!(speeds.last(), Some(&1200));
}

#[test]
fn auto_lap_one_mile_is_1609_whole_metres() {
    let settings = Settings {
        auto_lap: AutoLapChoice::OneMile,
        ..Settings::default()
    };
    // 1609.344 m rounded to whole metres: each mile lap is 0.344 m short.
    assert_eq!(
        settings.auto_lap_distance(false),
        Some(Distance::from_metres(1609))
    );
}

#[test]
fn speed_cap_without_a_machine_uses_the_app_range() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ChangeCapSpeed(i32::MAX));
    assert_eq!(rig.view().settings.cap_speed, 2500);
    rig.ui(UiIntent::ChangeCapSpeed(i32::MIN));
    assert_eq!(rig.view().settings.cap_speed, 100);
}

#[test]
fn incline_cap_is_held_to_the_machine_maximum_and_the_app_range() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ChangeCapIncline(i32::MAX));
    assert_eq!(
        rig.view().settings.cap_incline,
        400,
        "no machine: the app range"
    );
    let mut rig = Rig::connected();
    rig.ui(UiIntent::ChangeCapIncline(i32::MAX));
    assert_eq!(rig.view().settings.cap_incline, 150, "the machine maximum");
    rig.ui(UiIntent::ChangeCapIncline(i32::MIN));
    assert_eq!(rig.view().settings.cap_incline, 0);
}

#[test]
fn density_is_saved() {
    let mut rig = Rig::new(SimConfig::full_control());
    assert_eq!(rig.view().settings.density, Density::Auto);
    rig.ui(UiIntent::SetDensity(Density::Compact));
    assert_eq!(rig.view().settings.density, Density::Compact);
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::SaveSettings(s) if s.density == Density::Compact
    )));
}
