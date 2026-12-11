//! The user's settings: what is stored, its defaults and its limits.

use fennecpace_core::control::belt::{ControlConfig, GentleStop};
use fennecpace_core::control::targets::{RampConfig, RampRate, TargetConfig};
use fennecpace_core::features::{Feature, FeatureFlags};
use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::session::RecorderConfig;
use fennecpace_core::units::{Distance, Incline, MILE_M, Speed};
use serde::{Deserialize, Serialize};

use fennecpace_core::cues::CueSettings;

use super::types::{AutoLapChoice, Density, SettingKey, Units, Volume};
use super::zones::HrZones;

/// Speed cap the app starts with, 0.01 km/h.
///
/// A product choice for now, not a measured safe value: `UserCaps` has no default on purpose
/// (see `fennecpace_core::safety::caps`), so the app picks one that is moderate for a first run
/// and lets the user change it in Settings.
pub const DEFAULT_CAP_SPEED: u16 = 1200;
/// Incline cap the app starts with, 0.1 %. Same reasoning as [`DEFAULT_CAP_SPEED`].
pub const DEFAULT_CAP_INCLINE: i16 = 100;

/// Lowest and highest speed cap the settings accept while no machine range is known. Once a
/// machine is connected the cap is also held at or below its maximum.
pub const CAP_SPEED_RANGE: (u16, u16) = (100, 2500);
/// Lowest and highest incline cap while no machine range is known.
pub const CAP_INCLINE_RANGE: (i16, i16) = (0, 400);
/// Ramp rate range, 0.01 km/h per second: [`RampRate::MIN`] to [`RampRate::MAX`] (0.2 to
/// 3.0 km/h per second).
pub const RAMP_RATE_RANGE: (u16, u16) = (
    RampRate::MIN.centi_kmh_per_s(),
    RampRate::MAX.centi_kmh_per_s(),
);
/// Ramp rate the app starts with, 0.01 km/h per second: [`RampRate::DEFAULT`] (1.0 km/h per
/// second).
pub const DEFAULT_RAMP_RATE: u16 = RampRate::DEFAULT.centi_kmh_per_s();
/// The ramp rates offered in Settings. Chosen, not measured: replace with what a real
/// treadmill shows to be comfortable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RampPreset {
    /// 0.5 km/h per second.
    Slow,
    /// 1.0 km/h per second, the default ([`DEFAULT_RAMP_RATE`]).
    Normal,
    /// 2.0 km/h per second.
    Fast,
}

impl RampPreset {
    /// Every preset, slowest first: the order of the choice in Settings.
    pub const ALL: [Self; 3] = [Self::Slow, Self::Normal, Self::Fast];

    /// The rate, 0.01 km/h per second; always within [`RAMP_RATE_RANGE`].
    #[must_use]
    pub const fn rate(self) -> u16 {
        match self {
            Self::Slow => 50,
            Self::Normal => DEFAULT_RAMP_RATE,
            Self::Fast => 200,
        }
    }

    /// The preset at this place in [`Self::ALL`]; `None` outside.
    #[must_use]
    pub fn from_index(index: i32) -> Option<Self> {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }

    /// The place in [`Self::ALL`] of the preset with exactly this rate; `None` for any other
    /// rate (a custom one, kept from an older settings file).
    #[must_use]
    pub fn index_of_rate(rate: u16) -> Option<usize> {
        Self::ALL.iter().position(|p| p.rate() == rate)
    }
}

/// Custom auto lap range, metres.
pub const CUSTOM_LAP_RANGE: (u32, u32) = (100, 100_000);

/// Everything the app stores. Unknown or missing fields load as their default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Settings {
    /// Display units.
    pub units: Units,
    /// Auto lap.
    pub auto_lap: AutoLapChoice,
    /// Custom auto lap distance, metres.
    pub auto_lap_custom_m: u32,
    /// A beep on manual and auto laps.
    pub lap_sound: bool,
    /// Auto lap also during workouts.
    pub auto_lap_in_workouts: bool,
    /// Countdown and step-start beeps before a step that is not faster. Before a faster step
    /// they always sound.
    pub countdown_beeps: bool,
    /// Master switch of the optional cue sounds. The mandatory cues (countdown before a faster
    /// step, speeding up, warnings) ignore it.
    pub sounds: bool,
    /// Loudness of every cue sound.
    pub volume: Volume,
    /// Spoken cues (stored; not built).
    pub voice_cues: bool,
    /// Keep the screen on during a run (stored; not built).
    pub keep_screen_on: bool,
    /// Gentle stop.
    pub gentle_stop: bool,
    /// Display density outside a run.
    pub density: Density,
    /// Speed cap, 0.01 km/h.
    pub cap_speed: u16,
    /// Incline cap, 0.1 %.
    pub cap_incline: i16,
    /// Ramp rate, 0.01 km/h per second.
    pub ramp_rate: u16,
    /// Experimental features switched on, by key. Keys this version does not know are kept,
    /// so a newer version's flags survive a round trip.
    pub features: Vec<String>,
    /// Preview features (on by default) switched off, by key. Unknown keys are kept as above.
    pub features_off: Vec<String>,
    /// The heart-rate sensor used last, by key, to reconnect when it is seen again. `None`: no
    /// sensor, or the user disconnected it.
    pub hr_sensor: Option<String>,
    /// Maximum heart rate and the heart-rate zones (feature `heart-rate-zones`).
    pub hr_zones: HrZones,
    /// Record session logs (feature `run-log`). Off unless the user switches it on.
    pub record_logs: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            units: Units::Metric,
            auto_lap: AutoLapChoice::OneKm,
            auto_lap_custom_m: 400,
            lap_sound: true,
            auto_lap_in_workouts: false,
            countdown_beeps: true,
            sounds: true,
            volume: Volume::Normal,
            voice_cues: false,
            keep_screen_on: true,
            gentle_stop: true,
            density: Density::Auto,
            cap_speed: DEFAULT_CAP_SPEED,
            cap_incline: DEFAULT_CAP_INCLINE,
            ramp_rate: DEFAULT_RAMP_RATE,
            features: Vec::new(),
            features_off: Vec::new(),
            hr_sensor: None,
            hr_zones: HrZones::default(),
            record_logs: false,
        }
    }
}

impl Settings {
    /// The same settings with every number inside its range. Applied after loading, so a hand-
    /// edited file cannot set a cap of 100 km/h.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.cap_speed = self.cap_speed.clamp(CAP_SPEED_RANGE.0, CAP_SPEED_RANGE.1);
        self.cap_incline = self
            .cap_incline
            .clamp(CAP_INCLINE_RANGE.0, CAP_INCLINE_RANGE.1);
        self.ramp_rate = self.ramp_rate.clamp(RAMP_RATE_RANGE.0, RAMP_RATE_RANGE.1);
        self.auto_lap_custom_m = self
            .auto_lap_custom_m
            .clamp(CUSTOM_LAP_RANGE.0, CUSTOM_LAP_RANGE.1);
        self.hr_zones = self.hr_zones.sanitized();
        self.hr_sensor = self.hr_sensor.filter(|key| !key.is_empty());
        self
    }

    /// The caps for the belt controller.
    #[must_use]
    pub const fn caps(&self) -> UserCaps {
        UserCaps::new(
            Speed::from_centi_kmh(self.cap_speed),
            Incline::from_deci_percent(self.cap_incline),
        )
    }

    /// The belt controller configuration. The ramp rate can also be changed on a live
    /// controller (`Intent::SetRampRate`); gentle stop is fixed per controller, so its change
    /// takes effect when the next controller is built: at once while no treadmill is linked,
    /// else at the next connection.
    #[must_use]
    pub fn control_config(&self) -> ControlConfig {
        ControlConfig {
            targets: TargetConfig {
                ramp: RampConfig::from_rate(RampRate::from_centi_kmh_per_s(self.ramp_rate)),
                ..TargetConfig::default()
            },
            gentle_stop: self.gentle_stop.then(GentleStop::default),
            ..ControlConfig::default()
        }
    }

    /// The auto lap distance for a run, or `None`.
    #[must_use]
    pub const fn auto_lap_distance(&self, workout: bool) -> Option<Distance> {
        if workout && !self.auto_lap_in_workouts {
            return None;
        }
        match self.auto_lap {
            AutoLapChoice::Off => None,
            AutoLapChoice::OneKm => Some(Distance::from_metres(1000)),
            AutoLapChoice::OneMile => Some(Distance::from_metres(MILE_M)),
            AutoLapChoice::Custom => Some(Distance::from_metres(self.auto_lap_custom_m)),
        }
    }

    /// The recorder configuration for a run.
    #[must_use]
    pub fn recorder_config(&self, workout: bool) -> RecorderConfig {
        RecorderConfig {
            auto_lap: self.auto_lap_distance(workout),
            ..RecorderConfig::default()
        }
    }

    /// The switches of the optional cues.
    #[must_use]
    pub const fn cue_settings(&self) -> CueSettings {
        CueSettings {
            sounds: self.sounds,
            countdown_beeps: self.countdown_beeps,
            lap_sound: self.lap_sound,
        }
    }

    /// Sets one of the on/off settings.
    pub const fn set_option(&mut self, key: SettingKey, on: bool) {
        match key {
            SettingKey::LapSound => self.lap_sound = on,
            SettingKey::AutoLapInWorkouts => self.auto_lap_in_workouts = on,
            SettingKey::CountdownBeeps => self.countdown_beeps = on,
            SettingKey::Sounds => self.sounds = on,
            SettingKey::VoiceCues => self.voice_cues = on,
            SettingKey::KeepScreenOn => self.keep_screen_on = on,
            SettingKey::GentleStop => self.gentle_stop = on,
        }
    }

    /// The stored feature flags. Unknown keys are skipped here and kept in [`Self::features`]
    /// and [`Self::features_off`].
    #[must_use]
    pub fn flags(&self) -> FeatureFlags {
        let mut flags = FeatureFlags::from_persisted(self.features.iter().map(String::as_str)).0;
        let _skipped = flags.apply_persisted_off(self.features_off.iter().map(String::as_str));
        flags
    }

    /// Switches a known feature in the stored list. Returns `false` for an unknown key.
    pub fn set_feature(&mut self, key: &str, on: bool) -> bool {
        let Ok(feature) = key.parse::<Feature>() else {
            return false;
        };
        let mut flags = self.flags();
        flags.set(feature, on);
        // Keep unknown keys, rewrite the known ones from the flags.
        let unknown = |list: &[String]| -> Vec<String> {
            list.iter()
                .filter(|k| k.parse::<Feature>().is_err())
                .cloned()
                .collect()
        };
        let mut on = unknown(&self.features);
        on.extend(flags.persisted_keys().map(str::to_owned));
        let mut off = unknown(&self.features_off);
        off.extend(flags.persisted_off_keys().map(str::to_owned));
        self.features = on;
        self.features_off = off;
        true
    }
}

/// Adds `delta` to `value` and clamps into `low..=high`, without overflow.
#[must_use]
pub fn step_u16(value: u16, delta: i32, low: u16, high: u16) -> u16 {
    let next = i64::from(value).saturating_add(i64::from(delta));
    let clamped = next.clamp(i64::from(low), i64::from(high.max(low)));
    u16::try_from(clamped).unwrap_or(low)
}

/// As [`step_u16`] for `i16`.
#[must_use]
pub fn step_i16(value: i16, delta: i32, low: i16, high: i16) -> i16 {
    let next = i64::from(value).saturating_add(i64::from(delta));
    let clamped = next.clamp(i64::from(low), i64::from(high.max(low)));
    i16::try_from(clamped).unwrap_or(low)
}
