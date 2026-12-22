//! The Pace tab's intents and the place where pace zones meet the workouts (feature
//! `pace-zones`).
//!
//! The zones in force ([`App::zone_table`]) are the user's while the feature is on and the
//! default table while it is off. The user's zones stay in the settings file either way, so
//! they are back when the feature is switched on again.
//!
//! After every user intent [`App::sync_zones`] writes each zone's speed (the middle of its
//! range) into the steps that ask for it, in the saved workouts, the templates and the draft.
//! Everything that shows or starts a workout reads that speed, so a changed zone changes
//! every workout that uses it from then on. A run under way has its own copy of the workout
//! and is not touched. The speeds still pass the belt controller like every other target: a
//! zone above the user's limit or the machine's range is held there.

use std::borrow::Cow;

use fennecpace_core::features::Feature;
use fennecpace_core::units::Speed;
use fennecpace_core::workout::model::{StepRef, Target};

use super::pace_zones::{PaceZones, THRESHOLD_HR_RANGE, threshold_pace_refused};
use super::typed::{Scale, stepper_value};
use super::types::PaceAction;
use super::view::HrSuggestion;
use super::zones::ZONE_NAMES;
use super::{App, fields};

/// Said when a zone cannot be deleted just now.
const WORKOUTS_BUSY: &str = "A workout is being saved. Try again in a moment.";

impl App {
    /// The pace zones in force: the user's, or the default table while the feature is off.
    #[must_use]
    pub fn zone_table(&self) -> Cow<'_, PaceZones> {
        if self.feature(Feature::PaceZones) {
            Cow::Borrowed(&*self.settings.pace_zones)
        } else {
            Cow::Owned(PaceZones::default())
        }
    }

    /// Writes the zones' speeds and the walking speed into the workouts (see the module
    /// documentation).
    pub(super) fn sync_zones(&mut self) {
        let table = self.zone_table().into_owned();
        let walking = Speed::from_centi_kmh(self.settings.gentle_stop_speed);
        self.catalogue
            .apply_zones(|zone| table.speed_of(zone), walking);
    }

    /// The zone chosen for a step in the editor: `text` is its place in the zone list.
    /// A place the list does not have changes nothing.
    pub(super) fn set_step_zone(&mut self, at: StepRef, text: &str) {
        let table = self.zone_table();
        let chosen = text
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|index| table.get(index))
            .and_then(|(zone, _)| Some((zone, table.speed_of(zone)?)));
        if let Some((zone, speed)) = chosen {
            self.catalogue
                .set_step(at, |step| step.target = Target::Zone { zone, speed });
        }
    }

    /// One thing done on the Pace tab. Ignored while the feature is off (the tab is hidden).
    pub(super) fn pace_intent(&mut self, action: PaceAction, index: i32, steps: i32, text: &str) {
        if !self.feature(Feature::PaceZones) {
            return;
        }
        let units = self.settings.units;
        let before = self.settings.pace_zones.clone();
        let hr_before = self.settings.hr_zones;
        let at = usize::try_from(index).unwrap_or(usize::MAX);
        self.pace_error.clear();
        let zones = &mut self.settings.pace_zones;
        let mut deleted = None;
        match action {
            PaceAction::Rename => zones.rename(at, text),
            PaceAction::SlowStep => zones.change_slow(at, steps, units),
            PaceAction::FastStep => zones.change_fast(at, steps, units),
            PaceAction::SlowTyped | PaceAction::FastTyped => {
                match fields::parse_pace(text, units) {
                    Ok(pace) if action == PaceAction::SlowTyped => {
                        zones.set_slow(at, i64::from(pace.secs_per_km()));
                    }
                    Ok(pace) => zones.set_fast(at, i64::from(pace.secs_per_km())),
                    Err(message) => self.pace_error = message,
                }
            }
            PaceAction::Reset => zones.reset(at),
            PaceAction::Add => {
                zones.add();
            }
            // The workouts of the zone are stored again, and they would lack an edit that is
            // being written.
            PaceAction::Delete if self.catalogue.saving() => {
                WORKOUTS_BUSY.clone_into(&mut self.pace_error);
            }
            PaceAction::Delete => deleted = zones.delete(at),
            PaceAction::ThresholdPaceStep => zones.change_threshold_pace(steps, units),
            PaceAction::ThresholdPaceTyped if text.trim().is_empty() => {
                let _cleared = zones.set_threshold_pace(None);
            }
            PaceAction::ThresholdPaceTyped => match fields::parse_pace(text, units) {
                Ok(pace) => {
                    if zones.set_threshold_pace(Some(pace)).is_err() {
                        self.pace_error = threshold_pace_refused(units);
                    }
                }
                Err(message) => self.pace_error = message,
            },
            PaceAction::ThresholdPaceClear => {
                let _cleared = zones.set_threshold_pace(None);
            }
            PaceAction::ThresholdHrStep => zones.change_threshold_hr(steps),
            PaceAction::ThresholdHrTyped => {
                let (low, high) = THRESHOLD_HR_RANGE;
                if text.trim().is_empty() {
                    zones.set_threshold_hr(None);
                } else if let Some(bpm) =
                    stepper_value(text, Scale::ONE, 1, i32::from(low), i32::from(high))
                {
                    zones.set_threshold_hr(Some(i64::from(bpm)));
                }
            }
            PaceAction::ThresholdHrClear => zones.set_threshold_hr(None),
            PaceAction::ApplySuggestion => {
                zones.apply_suggestion();
            }
            PaceAction::ApplyHrSuggestion => {
                if let Some(bpm) = zones.threshold_hr() {
                    self.settings.hr_zones.apply_suggested(bpm);
                }
            }
        }
        if self.settings.pace_zones != before || self.settings.hr_zones != hr_before {
            self.save();
        }
        // The steps that asked for a deleted zone keep its last speed; that speed is stored
        // now, so it is the same after a restart.
        if let Some(zone) = deleted
            && self.catalogue.saved_uses(zone)
        {
            self.save_workouts();
        }
    }

    /// The heart-rate zones as they are and as the threshold heart rate suggests them, and the
    /// sentence that says why there is no suggestion ("" when there is one or no threshold
    /// heart rate).
    pub(super) fn hr_suggestion_view(&self) -> (Vec<HrSuggestion>, String) {
        let zones = &self.settings.hr_zones;
        let Some(bpm) = self.settings.pace_zones.threshold_hr() else {
            return (Vec::new(), String::new());
        };
        match zones.suggested_lows(bpm) {
            Ok(lows) => {
                let rows = zones
                    .bounds()
                    .iter()
                    .zip(zones.bounds_of(&lows))
                    .zip(ZONE_NAMES)
                    .enumerate()
                    .map(|(i, ((now, new), name))| HrSuggestion {
                        name: format!("Z{} {name}", i + 1),
                        current: format!("{}–{} bpm", now.0, now.1),
                        suggested: format!("{}–{} bpm", new.0, new.1),
                    })
                    .collect();
                (rows, String::new())
            }
            Err(why) => (Vec::new(), why.to_owned()),
        }
    }
}
