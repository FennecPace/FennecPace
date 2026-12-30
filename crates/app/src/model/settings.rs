//! The user's settings: what is stored, its defaults and its limits.

use fennecpace_core::control::belt::{ControlConfig, GentleStop};
use fennecpace_core::control::targets::{RampConfig, RampRate, TargetConfig};
use fennecpace_core::features::{Feature, FeatureFlags};
use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::session::RecorderConfig;
use fennecpace_core::units::{Distance, Incline, MILE_M, Speed};
use serde::{Deserialize, Serialize};

use fennecpace_core::cues::CueSettings;

use super::pace_zones::PaceZones;
use super::quick::{self, DEFAULT_QUICK_INCLINES, DEFAULT_QUICK_SPEEDS};
use super::types::{AutoLapChoice, Density, SettingKey, Units, Volume};
use super::voice::VoiceMessages;
use super::voices::VoiceChoice;
use super::zones::HrZones;
use crate::model::workout_share::zwo::RacePaces;
use crate::zwo::Race;

/// Speed cap the app starts with, 0.01 km/h.
///
/// A product choice for now, not a measured safe value: `UserCaps` has no default on purpose
/// (see `fennecpace_core::safety::caps`), so the app picks one and lets the user change it in
/// Settings. High enough that an ordinary interval session is not held back on the first run.
pub const DEFAULT_CAP_SPEED: u16 = 1600;
/// Incline cap the app starts with, 0.1 %. Same reasoning as [`DEFAULT_CAP_SPEED`].
pub const DEFAULT_CAP_INCLINE: i16 = 100;

/// Lowest and highest speed cap the settings accept, with or without a machine. The cap is the
/// user's choice and is not narrowed to the connected machine's range: the belt controller
/// bounds every write by the lower of the cap and that range.
pub const CAP_SPEED_RANGE: (u16, u16) = (100, 2500);
/// Lowest and highest incline cap, as [`CAP_SPEED_RANGE`].
pub const CAP_INCLINE_RANGE: (i16, i16) = (0, 400);
/// One step of the speed cap stepper, 0.01 km/h (its buttons send this; a typed cap is
/// rounded to it).
pub const CAP_SPEED_STEP: u16 = 50;
/// One step of the incline cap stepper, 0.1 %, as [`CAP_SPEED_STEP`].
pub const CAP_INCLINE_STEP: i16 = 5;
/// Ramp rate range, 0.01 km/h per second: [`RampRate::MIN`] to [`RampRate::MAX`] (0.1 to
/// 3.0 km/h per second). The same limits hold at load, at import and in the Settings stepper.
pub const RAMP_RATE_RANGE: (u16, u16) = (
    RampRate::MIN.centi_kmh_per_s(),
    RampRate::MAX.centi_kmh_per_s(),
);
/// Ramp rate the app starts with, 0.01 km/h per second: [`RampRate::DEFAULT`] (1.0 km/h per
/// second).
pub const DEFAULT_RAMP_RATE: u16 = RampRate::DEFAULT.centi_kmh_per_s();
/// Step of the custom ramp rate in Settings, 0.01 km/h per second: 0.1 km/h per second.
pub const RAMP_RATE_STEP: u16 = 10;
/// Range of the speed the gentle stop slows to, 0.01 km/h: 1.0 to 6.0 km/h. A machine whose
/// lowest speed is higher slows to that.
pub const GENTLE_STOP_SPEED_RANGE: (u16, u16) = (100, 600);
/// The speed the gentle stop slows to unless the user sets another, 0.01 km/h: a slow walk.
pub const DEFAULT_GENTLE_STOP_SPEED: u16 = 300;
/// One step of its stepper, 0.01 km/h, as [`CAP_SPEED_STEP`].
pub const GENTLE_STOP_SPEED_STEP: u16 = 50;
/// How far one press of + or − may move the incline, 0.1 %: 0.1 to 3.0 %. A treadmill that
/// reports coarser steps moves by those.
pub const INCLINE_STEP_RANGE: (u16, u16) = (1, 30);
/// The steps offered beside "Custom", 0.1 %: the order of the choice in Settings.
pub const INCLINE_STEP_PRESETS: [u16; 3] = [5, 10, 20];
/// The step unless the user picks another, 0.1 %: machines are known to report steps of 0.1 % and
/// to move only every 0.5 %.
pub const DEFAULT_INCLINE_STEP: u16 = 5;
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
    /// rate (a custom one). A custom rate equal to a preset is that preset: Settings shows it
    /// selected the next time it opens.
    #[must_use]
    pub fn index_of_rate(rate: u16) -> Option<usize> {
        Self::ALL.iter().position(|p| p.rate() == rate)
    }
}

/// Version of the settings layout this build writes. A file without a version is from before
/// version 1 and is migrated once when it is read ([`Settings::sanitized`]).
///
/// - 1: working features are switched by one setting each, no longer by a feature flag too
///   (see [`Settings::migrate_feature_switches`]).
/// - 2: the ramp lead is switched by the setting [`Settings::ramp_lead`], no longer by the
///   flag `ramp-lead` (see [`Settings::migrate_ramp_lead`]).
/// - 3: the session log is switched by the setting [`Settings::record_logs`]; its flag
///   `run-log` is on by default (see [`Settings::migrate_session_log`]).
pub const SETTINGS_VERSION: u32 = 3;

/// Custom auto lap range, metres.
pub const CUSTOM_LAP_RANGE: (u32, u32) = (100, 100_000);
/// A typed custom auto lap distance is put on this grid, metres.
pub const CUSTOM_LAP_STEP: i32 = 10;

/// Everything the app stores. Unknown or missing fields load as their default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Settings {
    /// Layout version, [`SETTINGS_VERSION`] when written by this build. Missing in older files,
    /// which then read as 0 (not as the default of a new file) and are migrated.
    #[serde(default)]
    pub version: u32,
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
    /// Spoken cues (only where the platform can speak). The one switch of voice cues.
    pub voice_cues: bool,
    /// The voice of the voice cues (Settings, "Voice"). Read leniently: an unknown name is the
    /// default.
    #[serde(deserialize_with = "VoiceChoice::lenient")]
    pub voice: VoiceChoice,
    /// Which kinds of voice cue are said, by category; the master switch [`Self::voice_cues`]
    /// wins. Only speech: tones and on-screen notices do not depend on it.
    pub voice_messages: VoiceMessages,
    /// Keep the screen on while a run is open. The one switch of that feature.
    pub keep_screen_on: bool,
    /// Pin the app to the screen during a run (Android; see [`crate::pin`]). Belongs to this
    /// device: the transfer codes do not carry it.
    pub pin_app: bool,
    /// Gentle stop.
    pub gentle_stop: bool,
    /// The speed the gentle stop slows to before the belt is stopped, 0.01 km/h. The transfer
    /// codes do not carry it: an older app refuses data it does not know.
    pub gentle_stop_speed: u16,
    /// Export a FIT file when a run is finished on its summary.
    pub export_fit_on_finish: bool,
    /// Display density outside a run.
    pub density: Density,
    /// Speed cap, 0.01 km/h.
    pub cap_speed: u16,
    /// Incline cap, 0.1 %.
    pub cap_incline: i16,
    /// How far one press of + or − moves the incline at least, 0.1 %: within
    /// [`INCLINE_STEP_RANGE`].
    /// The transfer codes do not carry it: an older app refuses data it does not know.
    pub incline_step: u16,
    /// Ramp rate, 0.01 km/h per second.
    pub ramp_rate: u16,
    /// "Ramp lead" on the Treadmill tab of Settings, the one switch of the ramp lead: a workout
    /// speeds up before a faster step so the belt is at pace when it starts. Off unless the user
    /// switches it on (never run on a real treadmill yet).
    pub ramp_lead: bool,
    /// Experimental features switched on, by key (Experimental and Developer in Settings). Keys this version does not know are kept,
    /// so a newer version's flags survive a round trip.
    pub features: Vec<String>,
    /// Preview features (on by default) switched off, by key ("Check my treadmill"). Unknown
    /// keys are kept as above.
    pub features_off: Vec<String>,
    /// The heart-rate sensor the user connected last, by key. Nothing connects from it: a
    /// sensor connects only on the user's tap, like a treadmill. `None`: no sensor, or the user
    /// disconnected or forgot it.
    pub hr_sensor: Option<String>,
    /// Heart-rate sensors: external sensors are listed on the Devices page and the stored one
    /// reconnects. The treadmill's own heart-rate field is shown either way. On by default.
    pub heart_rate_sensors: bool,
    /// Heart-rate zones as the user switched them. They are in use only while
    /// [`Self::heart_rate_sensors`] is on too ([`Self::zones_on`]); the choice is kept while
    /// sensors are off, so it comes back with them. On by default.
    pub heart_rate_zones: bool,
    /// Maximum heart rate and the heart-rate zones.
    pub hr_zones: HrZones,
    /// The user's pace zones and threshold values (feature `pace-zones`). A file from before
    /// them loads with the default table. Boxed: the settings stay small enough to pass
    /// around by value.
    pub pace_zones: Box<PaceZones>,
    /// `.zwo` workout files are exported and imported ([`crate::zwo`]). Off unless the user
    /// switches it on. This, the race and the paces stay on this device: the transfer codes do not carry
    /// them.
    pub zwo_workouts: bool,
    /// The map behind a route is loaded from OpenStreetMap, which then sees which area is shown
    /// ([`super::map`]). Off until the user asks for it; stays on this device, like the ones
    /// above.
    pub map_pictures: bool,
    /// The race of the runner's Zwift profile whose pace those files count in.
    pub zwo_race: Race,
    /// The runner's race paces. Up to 0.4.1 the key was `zwo-pace` and held the 10 km pace. Boxed as
    /// the pace zones.
    #[serde(alias = "zwo-pace")]
    pub zwo_paces: Box<RacePaces>,
    /// Session logs are recorded while the feature `run-log` is on too. Since version 1 the
    /// one switch "Session log" sets both together; before, "Record session logs" was a
    /// second switch next to the flag. Off by default.
    pub record_logs: bool,
    /// The quick speed buttons, 0.01 km/h: 3 to 8, ascending, no duplicates, 1.0 to 25.0 km/h
    /// in 0.1 km/h steps. Read leniently: a broken list is repaired, never the whole file
    /// lost (see [`quick::repaired`]).
    #[serde(deserialize_with = "quick::deserialize_speeds")]
    pub quick_speeds: Vec<u16>,
    /// The quick incline buttons, 0.1 %: as [`Self::quick_speeds`], -5.0 to 20.0 % in 0.5 %
    /// steps.
    #[serde(deserialize_with = "quick::deserialize_inclines")]
    pub quick_inclines: Vec<i16>,
    /// Phone workout editor: the profile chart folded to its one-line header. Off (shown) by
    /// default and in files written before it existed.
    pub workout_profile_collapsed: bool,
    /// "Send speed to a watch" on the Devices page, the one switch of the foot pod: the phone
    /// acts as a foot pod while a treadmill is connected. Off unless the user switches it on.
    pub foot_pod: bool,
    /// "Check for updates" (Settings, About): the release feed is asked at start and every two
    /// hours. On unless the user switches it off.
    pub check_updates: bool,
    /// The version of the safety notice the user agreed to on this device
    /// ([`super::safety_notice`]); 0, and absent in older files: never. A data export does not
    /// carry it and an import keeps this device's own, so the notice shows on a new device.
    pub safety_notice: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            units: Units::Metric,
            auto_lap: AutoLapChoice::OneKm,
            auto_lap_custom_m: 400,
            lap_sound: true,
            auto_lap_in_workouts: false,
            countdown_beeps: true,
            sounds: true,
            volume: Volume::Normal,
            voice_cues: false,
            voice: VoiceChoice::default(),
            voice_messages: VoiceMessages::default(),
            keep_screen_on: true,
            pin_app: false,
            gentle_stop: true,
            gentle_stop_speed: DEFAULT_GENTLE_STOP_SPEED,
            export_fit_on_finish: false,
            density: Density::Auto,
            cap_speed: DEFAULT_CAP_SPEED,
            cap_incline: DEFAULT_CAP_INCLINE,
            incline_step: DEFAULT_INCLINE_STEP,
            ramp_rate: DEFAULT_RAMP_RATE,
            ramp_lead: false,
            features: Vec::new(),
            features_off: Vec::new(),
            hr_sensor: None,
            heart_rate_sensors: true,
            heart_rate_zones: true,
            hr_zones: HrZones::default(),
            pace_zones: Box::default(),
            zwo_workouts: false,
            map_pictures: false,
            zwo_race: Race::default(),
            zwo_paces: Box::default(),
            record_logs: false,
            quick_speeds: DEFAULT_QUICK_SPEEDS.to_vec(),
            quick_inclines: DEFAULT_QUICK_INCLINES.to_vec(),
            workout_profile_collapsed: false,
            foot_pod: false,
            check_updates: true,
            // A fresh install has agreed to nothing: the notice shows at its first start.
            safety_notice: 0,
        }
    }
}

impl Settings {
    /// The same settings with every number inside its range, migrated to [`SETTINGS_VERSION`]
    /// if older. Applied after loading and importing, so a hand-edited file cannot set a cap of
    /// 100 km/h.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        if self.version < 1 {
            self.migrate_feature_switches();
        }
        if self.version < 2 {
            self.migrate_ramp_lead();
        }
        if self.version < 3 {
            self.migrate_session_log();
        }
        // A newer version's number is kept, so it is not migrated again by an older build.
        self.version = self.version.max(SETTINGS_VERSION);
        self.cap_speed = self.cap_speed.clamp(CAP_SPEED_RANGE.0, CAP_SPEED_RANGE.1);
        self.cap_incline = self
            .cap_incline
            .clamp(CAP_INCLINE_RANGE.0, CAP_INCLINE_RANGE.1);
        self.incline_step = self
            .incline_step
            .clamp(INCLINE_STEP_RANGE.0, INCLINE_STEP_RANGE.1);
        self.ramp_rate = self.ramp_rate.clamp(RAMP_RATE_RANGE.0, RAMP_RATE_RANGE.1);
        self.gentle_stop_speed = self
            .gentle_stop_speed
            .clamp(GENTLE_STOP_SPEED_RANGE.0, GENTLE_STOP_SPEED_RANGE.1);
        self.auto_lap_custom_m = self
            .auto_lap_custom_m
            .clamp(CUSTOM_LAP_RANGE.0, CUSTOM_LAP_RANGE.1);
        self.hr_zones = self.hr_zones.sanitized();
        self.hr_sensor = self.hr_sensor.filter(|key| !key.is_empty());
        self.zwo_paces = Box::new(self.zwo_paces.sanitized());
        self.quick_speeds = quick::repaired_speeds(&self.quick_speeds);
        self.quick_inclines = quick::repaired_inclines(&self.quick_inclines);
        self
    }

    /// Heart-rate zones are in use: switched on, and heart-rate sensors are on.
    #[must_use]
    pub const fn zones_on(&self) -> bool {
        self.heart_rate_sensors && self.heart_rate_zones
    }

    /// Version 0 to 1: a working feature had a flag and often a setting too; now the setting
    /// is its one switch. What the user had in effect is kept:
    ///
    /// - voice cues, foot pod (flags were experimental, off by default): on only if the flag
    ///   was on and the setting was on. Flag off and setting on was "off" in effect, so off.
    /// - keep the screen on (preview flag, on by default): on unless the flag was switched off
    ///   or the setting was off.
    /// - heart-rate sensors, heart-rate zones (preview flags, no setting before): on unless the
    ///   flag was switched off.
    /// - session log: the flag `run-log` and "Record session logs" become one switch: on (both
    ///   stored on) only if both were on, else both off.
    /// - quick button editor: nothing to keep; the editor is always there.
    /// - check my treadmill (experimental, now preview and on by default): a stored "on" is
    ///   the default now and is dropped.
    ///
    /// The keys of the moved flags leave both lists; unknown keys stay.
    pub fn migrate_feature_switches(&mut self) {
        let on = |key: &str| self.features.iter().any(|k| k == key);
        let off = |key: &str| self.features_off.iter().any(|k| k == key);
        let voice_cues = self.voice_cues && on(Feature::VoiceCues.key());
        let foot_pod = self.foot_pod && on(Feature::FootPod.key());
        let keep_screen_on = self.keep_screen_on && !off(Feature::KeepScreenOn.key());
        let sensors = !off(Feature::HeartRateSensor.key());
        let zones = !off(Feature::HeartRateZones.key());
        let run_log = self.record_logs && on(Feature::RunLog.key());

        self.voice_cues = voice_cues;
        self.foot_pod = foot_pod;
        self.keep_screen_on = keep_screen_on;
        self.heart_rate_sensors = sensors;
        self.heart_rate_zones = zones;
        self.record_logs = run_log;
        let moved = [
            Feature::VoiceCues,
            Feature::FootPod,
            Feature::KeepScreenOn,
            Feature::HeartRateSensor,
            Feature::HeartRateZones,
            Feature::QuickButtonEditor,
            Feature::MachineCheck,
            Feature::RunLog,
        ];
        let kept = |list: &mut Vec<String>| {
            list.retain(|k| !moved.iter().any(|f| f.key() == k));
        };
        kept(&mut self.features);
        kept(&mut self.features_off);
        if run_log {
            self.features.push(Feature::RunLog.key().to_owned());
        }
    }

    /// Version 2 to 3: the flag `run-log` is on by default from here, and the choice alone
    /// decides. What was in effect is kept: on only if the flag was switched on and the choice
    /// was on. The flag's key leaves both lists; other keys stay.
    pub fn migrate_session_log(&mut self) {
        let key = Feature::RunLog.key();
        self.record_logs = self.record_logs && self.features.iter().any(|k| k == key);
        self.features.retain(|k| k != key);
        self.features_off.retain(|k| k != key);
    }

    /// Version 1 to 2: the experimental flag `ramp-lead` becomes the setting
    /// [`Self::ramp_lead`]. On only if the flag was switched on; the key leaves the list of
    /// features, other keys (unknown ones too) stay.
    pub fn migrate_ramp_lead(&mut self) {
        let key = Feature::RampLead.key();
        self.ramp_lead = self.features.iter().any(|k| k == key);
        self.features.retain(|k| k != key);
    }

    /// The caps for the belt controller.
    #[must_use]
    pub const fn caps(&self) -> UserCaps {
        UserCaps::new(
            Speed::from_centi_kmh(self.cap_speed),
            Incline::from_deci_percent(self.cap_incline),
        )
    }

    /// The gentle stop for the belt controller, or `None` to stop at once.
    #[must_use]
    pub fn gentle_stop_config(&self) -> Option<GentleStop> {
        self.gentle_stop.then(|| GentleStop {
            walking_pace: Speed::from_centi_kmh(self.gentle_stop_speed),
            ..GentleStop::default()
        })
    }

    /// The belt controller configuration. The ramp rate (`Intent::SetRampRate`) and the gentle
    /// stop (`BeltController::set_gentle_stop`) can also be changed on a live controller.
    #[must_use]
    pub fn control_config(&self) -> ControlConfig {
        ControlConfig {
            targets: TargetConfig {
                ramp: RampConfig::from_rate(RampRate::from_centi_kmh_per_s(self.ramp_rate)),
                ..TargetConfig::default()
            },
            gentle_stop: self.gentle_stop_config(),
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
            SettingKey::PinApp => self.pin_app = on,
            SettingKey::HeartRateSensors => self.heart_rate_sensors = on,
            SettingKey::HeartRateZones => self.heart_rate_zones = on,
            SettingKey::GentleStop => self.gentle_stop = on,
            SettingKey::RampLead => self.ramp_lead = on,
            SettingKey::ExportFitOnFinish => self.export_fit_on_finish = on,
            SettingKey::ZwoWorkouts => self.zwo_workouts = on,
            SettingKey::MapPictures => self.map_pictures = on,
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
