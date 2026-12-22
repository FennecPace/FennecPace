//! Settings and feature flags in the model.

use fennecpace_core::units::Distance;
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::SimConfig;

use super::{Rig, secs, speed_writes};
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
    let settings = rig.view().settings;
    assert_eq!(settings.developer_features[1].key, "simulated-treadmill");
    assert!(settings.developer_features[1].enabled);
    assert!(
        settings
            .features
            .iter()
            .all(|f| f.key != "simulated-treadmill"),
        "under Developer, not Experimental"
    );
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::SaveSettings(s) if s.features == ["simulated-treadmill"]
    )));
}

#[test]
fn switching_the_simulator_off_disconnects_its_treadmill_and_sensor() {
    let mut rig = Rig::with(Settings::default(), None, SimConfig::full_control());
    let switch = |on| UiIntent::SetFeature("simulated-treadmill".to_owned(), on);
    rig.ui(switch(true));
    rig.connect();
    rig.ui(UiIntent::Connect(
        crate::model::sensor::SIM_SENSOR_KEY.to_owned(),
    ));
    rig.commands.clear();
    // Another switch leaves the links alone.
    rig.ui(UiIntent::SetFeature("workout-sharing".to_owned(), false));
    assert!(!rig.commands.contains(&Command::Disconnect));

    rig.ui(switch(false));
    assert!(rig.commands.contains(&Command::Disconnect));
    assert!(rig.commands.contains(&Command::DisconnectSensor));
    assert!(!rig.view().sim.visible, "no simulator console");
    // Nothing is locked: a device can be connected again.
    rig.ui(switch(true));
    rig.commands.clear();
    rig.ui(UiIntent::ConnectSimulator);
    assert!(matches!(rig.commands.first(), Some(Command::Connect(_))));
}

#[test]
fn switching_the_simulator_off_while_it_connects_ends_the_attempt() {
    let mut rig = Rig::with(Settings::default(), None, SimConfig::full_control());
    let switch = |on| UiIntent::SetFeature("simulated-treadmill".to_owned(), on);
    rig.ui(switch(true));
    // Without the driver's answer: the connect stays under way.
    rig.app
        .handle(crate::model::Input::Ui(UiIntent::ConnectSimulator));
    rig.commands.clear();
    rig.ui(switch(false));
    assert!(rig.commands.contains(&Command::Disconnect));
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
fn environment_override_still_switches_the_flags_that_remain() {
    let rig = Rig::with(
        Settings::default(),
        Some("ramp-lead,simulated-treadmill,voice-cues,heart-rate-sensor"),
        SimConfig::full_control(),
    );
    let view = rig.view().settings;
    let on = |list: &[crate::model::view::FeatureFlag], key: &str| {
        list.iter().any(|f| f.key == key && f.enabled)
    };
    assert!(on(&view.developer_features, "simulated-treadmill"));
    // Keys of features that became settings are accepted and change no setting.
    assert!(!view.voice_cues);
    assert!(!view.ramp_lead);
    assert!(view.heart_rate_sensors);
    assert!(rig.app.settings().features.is_empty(), "nothing stored");
}

#[test]
fn the_switch_lists_follow_each_features_stage() {
    // No feature is named here: the lists are built from the stages, so moving a feature to
    // another stage or changing its default needs no edit of this test.
    use fennecpace_core::features::{Feature, Stage};
    let view = Rig::new(SimConfig::full_control()).view().settings;
    let developer = [Feature::RunLog, Feature::SimulatedTreadmill];
    let keys = |list: &[crate::model::view::FeatureFlag]| {
        list.iter().map(|f| f.key.clone()).collect::<Vec<_>>()
    };
    let experiments: Vec<_> = Feature::ALL
        .iter()
        .filter(|f| f.stage() == Stage::Experimental && !developer.contains(f))
        .map(|f| f.key().to_owned())
        .collect();
    assert_eq!(keys(&view.features), experiments);
    // The two developer switches stay under Developer whatever their stage.
    assert_eq!(
        keys(&view.developer_features),
        developer.map(|f| f.key().to_owned())
    );
}

#[test]
fn machine_check_switches_in_settings_and_is_stored_off() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetFeature("machine-check".to_owned(), false));
    assert!(!rig.view().settings.machine_check);
    assert!(!rig.view().check.enabled, "no entry on the Devices page");
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::SaveSettings(s) if s.features_off == ["machine-check"]
    )));
}

#[test]
fn unknown_feature_key_is_ignored() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetFeature("no-such-feature".to_owned(), true));
    assert!(rig.commands.is_empty());
}

/// A rig whose stored caps lie above the simulator's 20.0 km/h and 15.0 %.
fn rig_with_caps(cap_speed: u16, cap_incline: i16) -> Rig {
    let settings = Settings {
        cap_speed,
        cap_incline,
        ..Settings::default()
    };
    Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    )
}

fn caps_of(rig: &Rig) -> (i32, i32) {
    let view = rig.view().settings;
    (view.cap_speed, view.cap_incline)
}

#[test]
fn speed_cap_reaches_the_app_maximum_with_a_slower_machine_connected() {
    // The simulator reports 20.0 km/h; the cap is the user's choice up to 25.0 km/h.
    let mut rig = Rig::connected();
    rig.ui(UiIntent::ChangeCapSpeed(2500 - 1200));
    assert_eq!(rig.view().settings.cap_speed, 2500);
}

#[test]
fn speed_cap_one_past_the_app_maximum_holds_at_it() {
    let mut rig = rig_with_caps(2500, 100);
    rig.connect();
    rig.ui(UiIntent::ChangeCapSpeed(1));
    assert_eq!(rig.view().settings.cap_speed, 2500);
}

#[test]
fn speed_cap_reaches_the_app_minimum_with_a_machine_connected() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::ChangeCapSpeed(100 - 1200));
    assert_eq!(rig.view().settings.cap_speed, 100);
}

#[test]
fn speed_cap_one_below_the_app_minimum_holds_at_it() {
    let mut rig = rig_with_caps(100, 100);
    rig.connect();
    rig.ui(UiIntent::ChangeCapSpeed(-1));
    assert_eq!(rig.view().settings.cap_speed, 100);
}

#[test]
fn speed_cap_saturates_on_the_largest_steps() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::ChangeCapSpeed(i32::MAX));
    assert_eq!(rig.view().settings.cap_speed, 2500);
    rig.ui(UiIntent::ChangeCapSpeed(i32::MIN));
    assert_eq!(rig.view().settings.cap_speed, 100);
}

#[test]
fn stored_caps_above_the_machine_stay_as_stored_on_connect() {
    let mut rig = rig_with_caps(2500, 400);
    rig.connect();
    assert_eq!(caps_of(&rig), (2500, 400));
    // Nothing rewrote the stored settings either.
    assert!(!rig.commands.iter().any(
        |c| matches!(c, Command::SaveSettings(s) if s.cap_speed != 2500 || s.cap_incline != 400)
    ));
    // The controller of this link holds the user's caps; the machine range bounds its writes.
    assert_eq!(rig.app.live_caps(), (2500, 400));
}

#[test]
fn stored_caps_above_the_machine_stay_as_stored_after_disconnect() {
    let mut rig = rig_with_caps(2200, 200);
    rig.connect();
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    rig.advance(secs(1));
    assert_eq!(caps_of(&rig), (2200, 200));
    assert!(!rig.commands.iter().any(
        |c| matches!(c, Command::SaveSettings(s) if s.cap_speed != 2200 || s.cap_incline != 200)
    ));
}

#[test]
fn speed_written_with_a_cap_above_the_machine_is_the_machine_maximum_and_never_more() {
    let mut rig = rig_with_caps(2500, 100);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let before = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(2500));
    rig.advance(secs(40));
    let highest = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .max();
    assert_eq!(highest, Some(2000), "the simulator's maximum");
    assert_eq!(rig.sim_target(), 2000);
}

#[test]
fn incline_written_with_a_cap_above_the_machine_is_the_machine_maximum_and_never_more() {
    let mut rig = rig_with_caps(1200, 400);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let before = rig.write_count();
    rig.ui(UiIntent::RequestInclineDelta(400));
    rig.advance(secs(40));
    let written: Vec<i16> = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetInclination(incline) => Some(*incline),
            _ => None,
        })
        .collect();
    assert_eq!(written.iter().max(), Some(&150), "the simulator's maximum");
    assert_eq!(rig.device.sim.state().target_incline, 150);
}

#[test]
fn speed_cap_below_the_machine_maximum_still_limits() {
    let mut rig = rig_with_caps(1500, 100);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(2000));
    rig.advance(secs(40));
    assert_eq!(rig.sim_target(), 1500, "held at the cap");
}

#[test]
fn cap_raised_above_the_machine_during_a_run_never_raises_the_written_speed_above_it() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::ChangeCapSpeed(2500 - 1200));
    rig.ui(UiIntent::RequestSpeed(2500));
    rig.advance(secs(40));
    assert_eq!(rig.sim_target(), 2000);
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
    assert_eq!(low.sanitized().ramp_rate, 10);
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
        10,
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
#[test]
fn ramp_rate_change_mid_run_applies_to_the_next_write_without_a_jump() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    let start = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(3));
    let at_change = rig.write_count();
    let before = speed_writes(rig.writes_since(start));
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
    let after = speed_writes(rig.writes_since(at_change));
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
    let speeds = speed_writes(rig.writes_since(before));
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
fn incline_cap_reaches_the_app_maximum_with_a_flatter_machine_connected() {
    // The simulator reports 15.0 %; the cap is the user's choice up to 40.0 %.
    let mut rig = Rig::connected();
    rig.ui(UiIntent::ChangeCapIncline(400 - 100));
    assert_eq!(rig.view().settings.cap_incline, 400);
}

#[test]
fn incline_cap_one_past_each_end_of_the_app_range_holds_there() {
    let mut rig = rig_with_caps(1200, 400);
    rig.connect();
    rig.ui(UiIntent::ChangeCapIncline(1));
    assert_eq!(rig.view().settings.cap_incline, 400);
    let mut rig = rig_with_caps(1200, 0);
    rig.connect();
    rig.ui(UiIntent::ChangeCapIncline(-1));
    assert_eq!(rig.view().settings.cap_incline, 0);
}

#[test]
fn incline_cap_saturates_on_the_largest_steps() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::ChangeCapIncline(i32::MAX));
    assert_eq!(rig.view().settings.cap_incline, 400);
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

// --- gentle stop speed --------------------------------------------------------------------

#[test]
fn gentle_stop_speed_steps_to_both_limits_and_holds_there() {
    let mut rig = Rig::new(SimConfig::full_control());
    let start = rig.view().settings.gentle_stop_speed;
    rig.ui(UiIntent::ChangeGentleStopSpeed(50));
    assert_eq!(rig.view().settings.gentle_stop_speed, start + 50);
    rig.ui(UiIntent::ChangeGentleStopSpeed(i32::MIN));
    let view = rig.view().settings;
    assert_eq!(view.gentle_stop_speed, 100);
    assert!(!view.gentle_stop_room.lower && view.gentle_stop_room.raise);
    let saves = rig.commands.len();
    rig.ui(UiIntent::ChangeGentleStopSpeed(-50));
    assert_eq!(rig.commands.len(), saves, "nothing stored at the limit");
    rig.ui(UiIntent::ChangeGentleStopSpeed(i32::MAX));
    let view = rig.view().settings;
    assert_eq!(view.gentle_stop_speed, 600);
    assert!(view.gentle_stop_room.lower && !view.gentle_stop_room.raise);
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::SaveSettings(s) if s.gentle_stop_speed == 600
    )));
}

#[test]
fn gentle_stop_speed_limits_hold_at_load() {
    for (stored, loaded) in [(0, 100), (99, 100), (100, 100), (600, 600), (601, 600)] {
        let settings: Settings =
            serde_json::from_str(&format!(r#"{{"gentle-stop-speed":{stored}}}"#)).expect("valid");
        assert_eq!(settings.sanitized().gentle_stop_speed, loaded, "{stored}");
    }
}

#[test]
fn gentle_stop_speed_set_while_connected_holds_for_the_next_stop() {
    use fennecpace_ftms::codec::control_point::Request;
    for speed in [150_u16, 600] {
        let mut rig = Rig::connected();
        rig.ui(UiIntent::StartFreeRun);
        rig.start_belt();
        rig.ui(UiIntent::RequestSpeed(1000));
        rig.advance(secs(30));
        let now = rig.view().settings.gentle_stop_speed;
        rig.ui(UiIntent::ChangeGentleStopSpeed(i32::from(speed) - now));
        let before = rig.write_count();
        rig.ui(UiIntent::Stop);
        rig.advance(secs(30));
        let slowest = rig
            .writes_since(before)
            .iter()
            .filter_map(|r| match r {
                Request::SetTargetSpeed(v) => Some(*v),
                _ => None,
            })
            .min();
        assert_eq!(slowest, Some(speed));
        assert_eq!(rig.view().run.mode, crate::model::view::RunMode::None);
    }
}

// --- custom ramp rate ---------------------------------------------------------------------

#[test]
fn custom_ramp_rate_steps_by_a_tenth_from_the_rate_in_force() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ChangeRampRate(10));
    let view = rig.view();
    assert_eq!(
        (view.settings.ramp_rate, view.settings.ramp_preset),
        (110, -1)
    );
    assert_eq!(view.run.ramp_rate, 110, "the controller has it at once");
    assert_eq!(view.settings.ramp_rate_text, "1.1 km/h/s");
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::SaveSettings(s) if s.ramp_rate == 110
    )));
}

#[test]
fn custom_ramp_rate_equal_to_a_preset_is_that_preset() {
    let mut rig = Rig::with(
        Settings {
            ramp_rate: 60,
            ..Settings::default()
        },
        None,
        SimConfig::full_control(),
    );
    assert_eq!(rig.view().settings.ramp_preset, -1);
    rig.ui(UiIntent::ChangeRampRate(-10));
    // The rule: a rate equal to a preset shows that preset (Settings picks it when it opens
    // again; while open, the page keeps "Custom" selected).
    assert_eq!(rig.view().settings.ramp_rate, 50);
    assert_eq!(rig.view().settings.ramp_preset, 0);
}

#[test]
fn custom_ramp_rate_accepts_both_limits_and_holds_there() {
    let mut rig = Rig::with(
        Settings {
            ramp_rate: 20,
            ..Settings::default()
        },
        None,
        SimConfig::full_control(),
    );
    rig.ui(UiIntent::ChangeRampRate(-10));
    let view = rig.view().settings;
    assert_eq!(view.ramp_rate, 10, "0.1 km/h per second is accepted");
    assert!(!view.ramp_room.lower);
    assert!(view.ramp_room.raise);
    let saves = rig.commands.len();
    rig.ui(UiIntent::ChangeRampRate(-10));
    rig.ui(UiIntent::ChangeRampRate(i32::MIN));
    assert_eq!(rig.view().settings.ramp_rate, 10, "0.0 is clamped to 0.1");
    assert_eq!(rig.commands.len(), saves, "nothing stored at the limit");
    rig.ui(UiIntent::ChangeRampRate(i32::MAX));
    let view = rig.view().settings;
    assert_eq!(view.ramp_rate, 300, "3.0 km/h per second is accepted");
    assert!(!view.ramp_room.raise);
    rig.ui(UiIntent::ChangeRampRate(10));
    assert_eq!(rig.view().settings.ramp_rate, 300, "3.1 is clamped to 3.0");
    assert_eq!(rig.view().run.ramp_rate, 300);
}

#[test]
fn custom_ramp_rate_off_the_grid_snaps_to_it_on_the_first_step() {
    let mut rig = Rig::with(
        Settings {
            ramp_rate: 155,
            ..Settings::default()
        },
        None,
        SimConfig::full_control(),
    );
    assert_eq!(rig.view().settings.ramp_rate_text, "1.55 km/h/s");
    rig.ui(UiIntent::ChangeRampRate(10));
    assert_eq!(rig.view().settings.ramp_rate, 170);
}

#[test]
fn ramp_rate_limits_hold_at_load() {
    for (stored, loaded) in [(0, 10), (9, 10), (10, 10), (20, 20), (300, 300), (310, 300)] {
        let settings: Settings =
            serde_json::from_str(&format!(r#"{{"ramp-rate":{stored}}}"#)).expect("valid");
        assert_eq!(settings.sanitized().ramp_rate, loaded, "{stored}");
    }
}

#[test]
fn an_old_settings_file_with_the_old_lowest_rate_keeps_it() {
    let settings: Settings = serde_json::from_str(r#"{"ramp-rate":20}"#).expect("valid");
    let rig = Rig::with(settings, None, SimConfig::full_control());
    let view = rig.view();
    assert_eq!(view.settings.ramp_rate, 20);
    assert_eq!(view.settings.ramp_preset, -1);
    assert_eq!(view.run.ramp_rate, 20);
}

#[test]
fn ramp_rate_reads_in_imperial_units_with_two_decimals() {
    let mut rig = Rig::with(
        Settings {
            ramp_rate: 10,
            units: crate::model::Units::Imperial,
            ..Settings::default()
        },
        None,
        SimConfig::full_control(),
    );
    assert_eq!(rig.view().settings.ramp_rate_text, "0.06 mph/s");
    rig.ui(UiIntent::ChangeRampRate(10));
    assert_eq!(rig.view().settings.ramp_rate_text, "0.12 mph/s");
}

#[test]
fn slowest_ramp_rate_reaches_a_quick_speed_and_stops_on_it() {
    let mut rig = Rig::with(
        Settings {
            ramp_rate: 10,
            ..Settings::default()
        },
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.advance(secs(5));
    let before = rig.write_count();
    let from = rig.view().run.telemetry.speed;
    rig.ui(UiIntent::RequestSpeed(from + 50));
    rig.advance(secs(20));
    let speeds: Vec<u16> = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(v) => Some(*v),
            _ => None,
        })
        .collect();
    assert_eq!(speeds.len(), 5, "0.1 km/h per write: {speeds:?}");
    assert!(speeds.windows(2).all(|w| w[1] - w[0] == 10), "{speeds:?}");
    assert_eq!(i32::from(rig.sim_target()), from + 50);
    let after = rig.write_count();
    rig.advance(secs(10));
    assert_eq!(rig.write_count(), after, "nothing more once there");
}

#[test]
fn profile_is_shown_by_default() {
    let rig = Rig::new(SimConfig::full_control());
    assert!(!rig.view().workouts.profile_collapsed);
}

#[test]
fn folding_the_profile_is_stored_and_shown() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetProfileCollapsed(true));
    assert!(rig.view().workouts.profile_collapsed);
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::SaveSettings(s) if s.workout_profile_collapsed
    )));
    rig.ui(UiIntent::SetProfileCollapsed(false));
    assert!(!rig.view().workouts.profile_collapsed);
    assert!(matches!(
        rig.commands.last(),
        Some(Command::SaveSettings(s)) if !s.workout_profile_collapsed
    ));
}

#[test]
fn folding_the_profile_again_stores_nothing() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetProfileCollapsed(false));
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::SaveSettings(_)))
    );
}

// --- custom auto lap ----------------------------------------------------------------------

#[test]
fn custom_lap_distance_steps_to_both_limits_and_holds_there() {
    let mut rig = Rig::new(SimConfig::full_control());
    let start = rig.view().settings.auto_lap_custom_m;
    rig.ui(UiIntent::ChangeCustomLap(100));
    assert_eq!(rig.view().settings.auto_lap_custom_m, start + 100);
    rig.ui(UiIntent::ChangeCustomLap(i32::MIN));
    let view = rig.view().settings;
    assert_eq!(view.auto_lap_custom_m, 100);
    assert!(!view.auto_lap_room.lower && view.auto_lap_room.raise);
    let saves = rig.commands.len();
    rig.ui(UiIntent::ChangeCustomLap(-100));
    assert_eq!(rig.commands.len(), saves, "nothing stored at the limit");
    rig.ui(UiIntent::ChangeCustomLap(i32::MAX));
    let view = rig.view().settings;
    assert_eq!(view.auto_lap_custom_m, 100_000);
    assert!(view.auto_lap_room.lower && !view.auto_lap_room.raise);
}

#[test]
fn a_typed_custom_lap_distance_lands_on_ten_metres_and_in_range() {
    for (text, metres) in [
        ("1234", 1230),
        ("99", 100),
        ("100001", 100_000),
        ("x", 400),
        ("", 400),
    ] {
        let mut rig = Rig::new(SimConfig::full_control());
        rig.ui(UiIntent::ChangeCustomLap(
            400 - rig.view().settings.auto_lap_custom_m,
        ));
        rig.ui(UiIntent::TypeValue(
            crate::model::typed::Target::CustomLap,
            text.to_owned(),
        ));
        assert_eq!(rig.view().settings.auto_lap_custom_m, metres, "{text}");
    }
}

#[test]
fn the_steppers_of_the_limits_stop_at_the_ends_of_their_ranges() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ChangeCapSpeed(i32::MAX));
    rig.ui(UiIntent::ChangeCapIncline(i32::MIN));
    let view = rig.view().settings;
    assert!(view.cap_speed_room.lower && !view.cap_speed_room.raise);
    assert!(!view.cap_incline_room.lower && view.cap_incline_room.raise);
    // No threshold set: either button gives it a first value.
    assert_eq!(view.threshold_hr, 0);
    assert!(view.threshold_hr_room.lower && view.threshold_hr_room.raise);
}

#[test]
fn the_maximum_heart_rate_stops_at_the_low_of_a_custom_zone_five() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ChangeHrZoneUpper(4, -1));
    rig.ui(UiIntent::ChangeHrMax(i32::MIN));
    let view = rig.view().settings;
    assert!(!view.hr_max_room.lower && view.hr_max_room.raise);
}

#[test]
fn a_speed_typed_with_its_unit_is_read_in_that_unit() {
    let mut rig = Rig::new(SimConfig::full_control());
    let mut typed = |text: &str| {
        rig.ui(UiIntent::TypeValue(
            crate::model::typed::Target::CapSpeed,
            text.to_owned(),
        ));
        rig.view().settings.cap_speed
    };
    assert_eq!(typed("10 mph"), 1600);
    assert_eq!(typed("16 km/h"), 1600);
    assert_eq!(typed("12"), 1200);
}
