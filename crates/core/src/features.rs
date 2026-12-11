//! Runtime feature flags: new features ship switched off and are switched on per device.
//!
//! A new feature lands on `main` as [`Stage::Experimental`]. It stays off until the user switches it
//! on in Settings ("Experimental" list) or the [`ENV_VAR`] override names it. A feature the owner
//! wants everyone to see before it is proven can become [`Stage::Preview`]: on unless the user
//! switches it off in Settings. Once it is ready it becomes [`Stage::Stable`]: always on, no longer
//! switchable.
//!
//! # What a flag gates
//!
//! A flag gates a feature's entry points only: UI, menu items, device list entries. It never gates
//! or weakens a safety rule ([`crate::safety`]). Clamping to the machine range and the user's caps,
//! hold-to-stop, confirmation after a reconnect and "the machine wins" apply to experimental
//! features exactly as to stable ones.
//!
//! # Lifecycle
//!
//! 1. Add a [`Feature`] variant with [`Stage::Experimental`], a new [`Feature::key`], and add it to
//!    [`Feature::ALL`].
//! 2. Build the feature behind [`FeatureFlags::is_enabled`] checks at its entry points.
//! 3. Optionally [`Stage::Preview`]: on by default, still switchable off. The store then keeps the
//!    features switched *off* ([`FeatureFlags::persisted_off_keys`]).
//! 4. When it is ready, change its stage to [`Stage::Stable`]. It is now on for everyone and
//!    disappears from the switchable list.
//! 5. Remove the variant and every check for it. Its key may still sit in a store; loading skips it.
//!
//! A key is persisted, so it never changes and is never reused for a different feature.
//!
//! This crate does not read the environment. The app reads [`ENV_VAR`] and passes the value to
//! [`FeatureFlags::apply_env_override`].

use std::error::Error;
use std::fmt;
use std::str::FromStr;

/// Name of the environment variable that switches features on, for example
/// `FENNECPACE_FEATURES=simulated-treadmill`. The value is a comma-separated list of keys.
pub const ENV_VAR: &str = "FENNECPACE_FEATURES";

/// A feature behind a flag. One variant per flagged feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Feature {
    /// Offers the in-memory simulator as a device, so the app can be used without a treadmill.
    SimulatedTreadmill,
    /// Starts the ramp to a faster workout step before the step begins, so the belt is at pace
    /// when it starts. Switches the lead on and off only; every safety rule applies to a led
    /// target as to any other.
    RampLead,
    /// Heart-rate zones: five zones from the maximum heart rate, shown as bands behind the
    /// heart-rate line, as the current zone during a run and as time in zones in the history.
    /// Display only; it gates no control of the belt.
    HeartRateZones,
    /// Lists Bluetooth heart-rate sensors on the Devices page, to connect one next to the
    /// treadmill. Gates only that entry point: a connected sensor's heart rate is always shown.
    /// Display and recording only; it gates no control of the belt.
    HeartRateSensor,
    /// "Check my treadmill" on the Devices page: reads what a treadmill reports, listens to
    /// its live data, optionally tests control, and exports a report file. Gates only that
    /// entry point. The control test moves the belt through the belt controller like any run:
    /// every safety rule applies to it unchanged.
    MachineCheck,
    /// Session log: records what the treadmill reports and what the app sends, with the app's
    /// decisions in between, to a local file for troubleshooting. Observes only; it gates no
    /// control of the belt.
    RunLog,
}

/// Whether a feature is still opt-in or always on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Off unless switched on in Settings or by the [`ENV_VAR`] override.
    Experimental,
    /// On unless switched off in Settings. Not yet proven on hardware, so it can still be
    /// switched off if it misbehaves.
    Preview,
    /// Always on and cannot be switched off. The flag is due for removal.
    Stable,
}

impl Feature {
    /// Every feature, in declaration order.
    pub const ALL: &[Self] = &[
        Self::SimulatedTreadmill,
        Self::RampLead,
        Self::HeartRateZones,
        Self::HeartRateSensor,
        Self::MachineCheck,
        Self::RunLog,
    ];

    /// Stable kebab-case key, used in the store and in [`ENV_VAR`]. Never changes.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::SimulatedTreadmill => "simulated-treadmill",
            Self::RampLead => "ramp-lead",
            Self::HeartRateZones => "heart-rate-zones",
            Self::HeartRateSensor => "heart-rate-sensor",
            Self::MachineCheck => "machine-check",
            Self::RunLog => "run-log",
        }
    }

    /// Short user-facing name for the Settings list.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SimulatedTreadmill => "Simulated treadmill",
            Self::RampLead => "Ramp lead",
            Self::HeartRateZones => "Heart-rate zones",
            Self::HeartRateSensor => "Heart-rate sensors",
            Self::MachineCheck => "Check my treadmill",
            Self::RunLog => "Session log",
        }
    }

    /// One or two user-facing sentences for the Settings list.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::SimulatedTreadmill => {
                "Adds a simulated treadmill to the device list, so you can try the app without a \
                 treadmill. Nothing is sent over Bluetooth."
            }
            Self::RampLead => {
                "In a workout, starts speeding up before a faster step begins, so the belt is at \
                 pace when the step starts. Slower steps still begin at their start."
            }
            Self::HeartRateZones => {
                "Splits your heart rate into five zones from your maximum heart rate. Shows the \
                 current zone during a run and the time in each zone in the history."
            }
            Self::HeartRateSensor => {
                "Lists Bluetooth heart-rate sensors (chest straps, arm bands, watches that share \
                 heart rate) on the Devices page, so you can connect one next to the treadmill. \
                 Display only: it never changes the belt."
            }
            Self::MachineCheck => {
                "Adds \"Check my treadmill\" to the Devices page: reads what a treadmill reports, \
                 listens to its data for 20 seconds and writes a report file you can send to \
                 us. Read-only unless you start the control test, which moves the belt."
            }
            Self::RunLog => {
                "Records what the treadmill reports and what the app sends, for troubleshooting. \
                 The file stays on this device until you export it."
            }
        }
    }

    /// Current stage of the feature.
    #[must_use]
    pub const fn stage(self) -> Stage {
        match self {
            Self::SimulatedTreadmill | Self::RampLead | Self::MachineCheck | Self::RunLog => {
                Stage::Experimental
            }
            Self::HeartRateZones | Self::HeartRateSensor => Stage::Preview,
        }
    }

    /// Bit of this feature in [`FeatureFlags`]. The discriminant is the position in [`Self::ALL`].
    const fn bit(self) -> u32 {
        1 << self as u32
    }
}

// FeatureFlags holds one bit per feature in a u32.
const _: () = assert!(Feature::ALL.len() <= 32);

impl FromStr for Feature {
    type Err = UnknownFeatureKey;

    /// Parses a [`Feature::key`]. Exact match: no trimming, no case folding.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|feature| feature.key() == s)
            .ok_or_else(|| UnknownFeatureKey(s.to_owned()))
    }
}

/// The string is not the key of any [`Feature`]. Holds the string.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnknownFeatureKey(pub String);

impl fmt::Display for UnknownFeatureKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown feature key {:?}", self.0)
    }
}

impl Error for UnknownFeatureKey {}

/// The user's choices for this device. [`Default`] is no choice: experimental features off,
/// preview features on.
///
/// Stable features are never stored here; [`Self::is_enabled`] reports them as on regardless.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct FeatureFlags {
    /// Switched on explicitly (Settings or the [`ENV_VAR`] override).
    switched_on: u32,
    /// Preview features switched off explicitly.
    switched_off: u32,
}

impl FeatureFlags {
    /// Builds the flags from keys read from the store.
    ///
    /// Keys that match no [`Feature`] are skipped, not an error: they come from a newer version or
    /// from a removed flag. They are returned in input order so the caller can log them.
    #[must_use]
    pub fn from_persisted<'a>(keys: impl IntoIterator<Item = &'a str>) -> (Self, Vec<&'a str>) {
        let mut flags = Self::default();
        let skipped = flags.switch_on_keys(keys);
        (flags, skipped)
    }

    /// Switches off the preview features named by keys read from the store (see
    /// [`Self::persisted_off_keys`]). Unknown keys, and keys of features that are not in preview,
    /// are skipped and returned in input order.
    pub fn apply_persisted_off<'a>(
        &mut self,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> Vec<&'a str> {
        let mut skipped = Vec::new();
        for key in keys {
            match key.parse::<Feature>() {
                Ok(feature) if feature.stage() == Stage::Preview => self.set(feature, false),
                _ => skipped.push(key),
            }
        }
        skipped
    }

    /// Keys to write to the store: the switched-on experimental features, in [`Feature::ALL`] order.
    pub fn persisted_keys(&self) -> impl Iterator<Item = &'static str> {
        let switched_on = self.switched_on;
        Feature::ALL
            .iter()
            .filter(|feature| feature.stage() == Stage::Experimental)
            .filter(move |feature| switched_on & feature.bit() != 0)
            .map(|feature| feature.key())
    }

    /// Keys to write to the store as switched off: the preview features switched off, in
    /// [`Feature::ALL`] order.
    pub fn persisted_off_keys(&self) -> impl Iterator<Item = &'static str> {
        let switched_off = self.switched_off;
        Feature::ALL
            .iter()
            .filter(|feature| feature.stage() == Stage::Preview)
            .filter(move |feature| switched_off & feature.bit() != 0)
            .map(|feature| feature.key())
    }

    /// Whether the feature was switched on explicitly (Settings or the [`ENV_VAR`] override),
    /// whatever its default. Use it for an override set, so that a preview feature's default
    /// does not hide the user's "off".
    #[must_use]
    pub const fn is_switched_on(&self, feature: Feature) -> bool {
        self.switched_on & feature.bit() != 0
    }

    /// Whether the feature is on. Stable features are always on.
    #[must_use]
    pub fn is_enabled(&self, feature: Feature) -> bool {
        self.is_enabled_at(feature, feature.stage())
    }

    /// Switches an experimental or preview feature on or off. Has no effect on a stable feature.
    pub fn set(&mut self, feature: Feature, on: bool) {
        self.set_at(feature, feature.stage(), on);
    }

    /// The features that are on, stable ones included, in [`Feature::ALL`] order.
    pub fn enabled(&self) -> impl Iterator<Item = Feature> {
        let flags = *self;
        Feature::ALL
            .iter()
            .copied()
            .filter(move |&feature| flags.is_enabled(feature))
    }

    /// Applies the value of [`ENV_VAR`]: a comma-separated list of keys to switch on.
    ///
    /// Whitespace around keys and empty entries are ignored. Unknown keys are skipped and returned
    /// in input order so the caller can log them. The override only switches features on. Apply
    /// it to a copy that is not persisted, so the override does not end up in the store.
    pub fn apply_env_override<'a>(&mut self, value: &'a str) -> Vec<&'a str> {
        self.switch_on_keys(
            value
                .split(',')
                .map(str::trim)
                .filter(|key| !key.is_empty()),
        )
    }

    /// Switches on every known key and returns the unknown ones.
    fn switch_on_keys<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
        let mut skipped = Vec::new();
        for key in keys {
            match key.parse::<Feature>() {
                Ok(feature) => self.set(feature, true),
                Err(_) => skipped.push(key),
            }
        }
        skipped
    }

    /// [`Self::is_enabled`] with the stage passed in, so both stages are testable.
    fn is_enabled_at(&self, feature: Feature, stage: Stage) -> bool {
        match stage {
            Stage::Stable => true,
            Stage::Experimental => self.switched_on & feature.bit() != 0,
            Stage::Preview => self.switched_off & feature.bit() == 0,
        }
    }

    /// [`Self::set`] with the stage passed in, so both stages are testable.
    fn set_at(&mut self, feature: Feature, stage: Stage, on: bool) {
        let bit = feature.bit();
        match stage {
            // A stable feature is never stored, so it never ends up in the persisted keys.
            Stage::Stable => {
                self.switched_on &= !bit;
                self.switched_off &= !bit;
            }
            Stage::Experimental | Stage::Preview if on => {
                self.switched_on |= bit;
                self.switched_off &= !bit;
            }
            Stage::Experimental => self.switched_on &= !bit,
            Stage::Preview => {
                self.switched_on &= !bit;
                self.switched_off |= bit;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_round_trips() {
        for &feature in Feature::ALL {
            assert_eq!(feature.key().parse::<Feature>(), Ok(feature));
        }
    }

    #[test]
    fn keys_are_unique_kebab_case() {
        for (i, a) in Feature::ALL.iter().enumerate() {
            let key = a.key();
            assert!(!key.is_empty());
            assert!(
                key.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{key} is not kebab-case"
            );
            assert!(!key.starts_with('-') && !key.ends_with('-') && !key.contains("--"));
            for b in &Feature::ALL[i + 1..] {
                assert_ne!(key, b.key());
            }
        }
    }

    #[test]
    fn all_is_in_discriminant_order() {
        for (i, &feature) in Feature::ALL.iter().enumerate() {
            assert_eq!(feature as usize, i);
        }
    }

    #[test]
    fn every_feature_has_name_and_description() {
        for &feature in Feature::ALL {
            assert!(!feature.name().is_empty());
            assert!(!feature.description().is_empty());
        }
    }

    #[test]
    fn parse_rejects_unknown_and_inexact_keys() {
        let err = UnknownFeatureKey("no-such-feature".to_owned());
        assert_eq!("no-such-feature".parse::<Feature>(), Err(err.clone()));
        assert_eq!(err.to_string(), "unknown feature key \"no-such-feature\"");
        assert!(" simulated-treadmill".parse::<Feature>().is_err());
        assert!("Simulated-Treadmill".parse::<Feature>().is_err());
        assert!("".parse::<Feature>().is_err());
    }

    #[test]
    fn ramp_lead_is_experimental_and_off_by_default() {
        assert_eq!(Feature::RampLead.key(), "ramp-lead");
        assert_eq!(Feature::RampLead.stage(), Stage::Experimental);
        assert!(!FeatureFlags::default().is_enabled(Feature::RampLead));
        let mut flags = FeatureFlags::default();
        assert!(flags.apply_env_override("ramp-lead").is_empty());
        assert!(flags.is_enabled(Feature::RampLead));
        assert!(!flags.is_enabled(Feature::SimulatedTreadmill));
    }

    #[test]
    fn machine_check_is_experimental_and_off_by_default() {
        let feature = Feature::MachineCheck;
        assert_eq!(feature.key(), "machine-check");
        assert_eq!("machine-check".parse::<Feature>(), Ok(feature));
        assert_eq!(feature.stage(), Stage::Experimental);
        assert!(!FeatureFlags::default().is_enabled(feature));
        let mut flags = FeatureFlags::default();
        assert!(flags.apply_env_override("machine-check").is_empty());
        assert!(flags.is_enabled(feature));
    }

    #[test]
    fn run_log_is_experimental_and_off_by_default() {
        let feature = Feature::RunLog;
        assert_eq!(feature.key(), "run-log");
        assert_eq!("run-log".parse::<Feature>(), Ok(feature));
        assert_eq!(feature.name(), "Session log");
        assert_eq!(feature.stage(), Stage::Experimental);
        assert!(!FeatureFlags::default().is_enabled(feature));
        let mut flags = FeatureFlags::default();
        assert!(flags.apply_env_override("run-log").is_empty());
        assert!(flags.is_enabled(feature));
    }

    #[test]
    fn heart_rate_zones_is_preview_and_on_by_default() {
        let feature = Feature::HeartRateZones;
        assert_eq!(feature.key(), "heart-rate-zones");
        assert_eq!("heart-rate-zones".parse::<Feature>(), Ok(feature));
        assert_eq!(feature.stage(), Stage::Preview);
        assert!(FeatureFlags::default().is_enabled(feature));
    }

    #[test]
    fn heart_rate_sensor_is_preview_and_on_by_default() {
        let feature = Feature::HeartRateSensor;
        assert_eq!(feature.key(), "heart-rate-sensor");
        assert_eq!("heart-rate-sensor".parse::<Feature>(), Ok(feature));
        assert_eq!(feature.stage(), Stage::Preview);
        assert!(FeatureFlags::default().is_enabled(feature));
    }

    #[test]
    fn default_switches_only_preview_and_stable_features_on() {
        let flags = FeatureFlags::default();
        for &feature in Feature::ALL {
            assert_eq!(
                flags.is_enabled(feature),
                feature.stage() != Stage::Experimental,
                "{}",
                feature.key()
            );
            assert!(!flags.is_switched_on(feature));
        }
        assert_eq!(flags.persisted_keys().count(), 0);
        assert_eq!(flags.persisted_off_keys().count(), 0);
    }

    #[test]
    fn preview_feature_switches_off_and_back_on() {
        let feature = Feature::HeartRateZones;
        let mut flags = FeatureFlags::default();
        flags.set(feature, false);
        assert!(!flags.is_enabled(feature));
        assert_eq!(
            flags.persisted_off_keys().collect::<Vec<_>>(),
            [feature.key()]
        );
        // An "on" preview feature is the default and is not stored as an on-key.
        flags.set(feature, true);
        assert!(flags.is_enabled(feature));
        assert!(flags.is_switched_on(feature));
        assert_eq!(flags.persisted_keys().count(), 0);
        assert_eq!(flags.persisted_off_keys().count(), 0);
    }

    #[test]
    fn persisted_off_keys_round_trip_and_skip_the_rest() {
        let mut flags = FeatureFlags::default();
        flags.set(Feature::HeartRateSensor, false);
        let off: Vec<_> = flags.persisted_off_keys().collect();
        assert_eq!(off, ["heart-rate-sensor"]);

        let mut loaded = FeatureFlags::default();
        // An experimental key cannot be switched off this way: it is off already.
        let skipped = loaded.apply_persisted_off(["unknown", "heart-rate-sensor", "ramp-lead"]);
        assert_eq!(skipped, ["unknown", "ramp-lead"]);
        assert_eq!(loaded, flags);
        assert!(!loaded.is_enabled(Feature::HeartRateSensor));
        assert!(loaded.is_enabled(Feature::HeartRateZones));
    }

    #[test]
    fn env_override_marks_a_preview_feature_as_switched_on() {
        let mut flags = FeatureFlags::default();
        assert!(!flags.is_switched_on(Feature::HeartRateZones));
        assert!(flags.apply_env_override("heart-rate-zones").is_empty());
        assert!(flags.is_switched_on(Feature::HeartRateZones));
    }

    #[test]
    fn graduating_preview_to_stable_drops_the_stored_off() {
        let feature = Feature::HeartRateZones;
        let mut flags = FeatureFlags::default();
        flags.set_at(feature, Stage::Preview, false);
        assert!(!flags.is_enabled_at(feature, Stage::Preview));
        flags.set_at(feature, Stage::Stable, false);
        assert!(flags.is_enabled_at(feature, Stage::Stable));
        assert_eq!(flags.persisted_off_keys().count(), 0);
    }

    #[test]
    fn experimental_feature_switches_on_and_off() {
        let mut flags = FeatureFlags::default();
        flags.set(Feature::SimulatedTreadmill, true);
        assert!(flags.is_enabled(Feature::SimulatedTreadmill));
        let experimental_on = |flags: &FeatureFlags| {
            flags
                .enabled()
                .filter(|f| f.stage() == Stage::Experimental)
                .collect::<Vec<_>>()
        };
        assert_eq!(experimental_on(&flags), [Feature::SimulatedTreadmill]);
        flags.set(Feature::SimulatedTreadmill, false);
        assert!(!flags.is_enabled(Feature::SimulatedTreadmill));
        assert!(experimental_on(&flags).is_empty());
        assert_eq!(flags, FeatureFlags::default());
    }

    #[test]
    fn stable_feature_is_always_on_and_not_stored() {
        let feature = Feature::SimulatedTreadmill;
        let mut flags = FeatureFlags::default();
        assert!(flags.is_enabled_at(feature, Stage::Stable));

        flags.set_at(feature, Stage::Stable, false);
        assert!(flags.is_enabled_at(feature, Stage::Stable));

        flags.set_at(feature, Stage::Stable, true);
        assert!(flags.is_enabled_at(feature, Stage::Stable));
        assert_eq!(flags.persisted_keys().count(), 0);
    }

    #[test]
    fn graduating_to_stable_drops_the_stored_flag() {
        let feature = Feature::SimulatedTreadmill;
        let mut flags = FeatureFlags::default();
        flags.set_at(feature, Stage::Experimental, true);
        assert_eq!(flags.persisted_keys().collect::<Vec<_>>(), [feature.key()]);

        flags.set_at(feature, Stage::Stable, false);
        assert!(flags.is_enabled_at(feature, Stage::Stable));
        assert_eq!(flags.persisted_keys().count(), 0);
    }

    #[test]
    fn persisted_keys_round_trip() {
        let mut flags = FeatureFlags::default();
        flags.set(Feature::SimulatedTreadmill, true);
        let keys: Vec<_> = flags.persisted_keys().collect();
        assert_eq!(keys, ["simulated-treadmill"]);

        let (loaded, skipped) = FeatureFlags::from_persisted(keys);
        assert_eq!(loaded, flags);
        assert!(skipped.is_empty());
    }

    #[test]
    fn loading_skips_and_reports_unknown_keys() {
        let stored = [
            "flag-from-newer-version",
            "simulated-treadmill",
            "removed-flag",
        ];
        let (flags, skipped) = FeatureFlags::from_persisted(stored);
        assert!(flags.is_enabled(Feature::SimulatedTreadmill));
        assert_eq!(skipped, ["flag-from-newer-version", "removed-flag"]);
    }

    #[test]
    fn loading_nothing_gives_default() {
        let (flags, skipped) = FeatureFlags::from_persisted([]);
        assert_eq!(flags, FeatureFlags::default());
        assert!(skipped.is_empty());
    }

    #[test]
    fn env_override_switches_listed_features_on() {
        let mut flags = FeatureFlags::default();
        let skipped = flags.apply_env_override("simulated-treadmill");
        assert!(flags.is_enabled(Feature::SimulatedTreadmill));
        assert!(skipped.is_empty());
    }

    #[test]
    fn env_override_tolerates_whitespace_and_empty_entries() {
        let mut flags = FeatureFlags::default();
        let skipped = flags.apply_env_override(" , simulated-treadmill\t,, ");
        assert!(flags.is_enabled(Feature::SimulatedTreadmill));
        assert!(skipped.is_empty());
    }

    #[test]
    fn env_override_empty_value_changes_nothing() {
        for value in ["", "   ", ","] {
            let mut flags = FeatureFlags::default();
            assert!(flags.apply_env_override(value).is_empty());
            assert_eq!(flags, FeatureFlags::default());
        }
    }

    #[test]
    fn env_override_reports_unknown_keys() {
        let mut flags = FeatureFlags::default();
        let skipped = flags.apply_env_override("bogus, simulated-treadmill ,Simulated-Treadmill");
        assert!(flags.is_enabled(Feature::SimulatedTreadmill));
        assert_eq!(skipped, ["bogus", "Simulated-Treadmill"]);
    }

    #[test]
    fn env_override_does_not_switch_features_off() {
        let mut flags = FeatureFlags::default();
        flags.set(Feature::SimulatedTreadmill, true);
        let skipped = flags.apply_env_override("");
        assert!(skipped.is_empty());
        assert!(flags.is_enabled(Feature::SimulatedTreadmill));
    }
}
