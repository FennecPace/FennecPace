//! `.zwo` workout files in the library (setting [`Settings::zwo_workouts`], off at first): the
//! race pace of the runner they need, and the export sheet that asks for the format. The setting
//! is about the export and the pace on the Settings page: a `.zwo` file the user opens is
//! imported either way, as the import sheet asks for the pace itself.
//!
//! The runner chooses one of the five races of a Zwift profile ([`Settings::zwo_race`]) and
//! sets its pace; the paces set for the other races are kept ([`Settings::zwo_paces`]). The
//! Settings page, the export sheet and the import sheet all show and change them: a sheet
//! starts from the stored values, or from an estimate where the chosen race has none, and
//! stores what it shows when the user exports or imports. Cancel stores nothing.
//!
//! [`Settings::zwo_workouts`]: crate::model::settings::Settings::zwo_workouts
//! [`Settings::zwo_race`]: crate::model::settings::Settings::zwo_race
//! [`Settings::zwo_paces`]: crate::model::settings::Settings::zwo_paces

use fennecpace_core::units::Pace;
use fennecpace_core::workout::model::Workout;
use serde::{Deserialize, Deserializer, Serialize};

use crate::model::fields;
use crate::model::pace_zones::{between, stepped};
use crate::model::types::Units;
use crate::persist::workouts::{uses_no_target, uses_zones};
use crate::workout_file::{Incoming, WorkoutFile};
use crate::zwo::{self, PACE_BOUNDS, Race, RacePace, Zwo};

/// The pace the stepper starts from when there is neither a stored one nor an estimate:
/// 7:00 /km, slow on purpose as the threshold pace's.
const START: u16 = 420;

/// Said when a typed pace lies outside the accepted range.
#[must_use]
pub fn pace_refused(units: Units) -> String {
    format!("The pace has to be {}.", between(PACE_BOUNDS, units))
}

const PACE_MISSING: &str = "Enter the pace from your Zwift profile.";
const PACE_ESTIMATED: &str = "An estimate. Check your Zwift profile.";
const PACE_SAVED: &str = "The same pace as in your Zwift profile.";

/// Why several workouts cannot go into this kind of file.
const ONE_EACH: &str = "A Zwift file holds one workout: export them one by one.";
const OWN_FORMAT: &str = "For another FennecPace. Keeps everything.";
const ZONES_FIXED: &str = "Pace zones become fixed speeds.";
/// Said when the workout has a step without a target.
const NO_TARGET_FIXED: &str = "Steps without a target get your walking speed.";

/// The runner's pace for each race of [`Race::ALL`], seconds per kilometre; `None`: not set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(transparent)]
pub struct RacePaces([Option<u16>; 5]);

impl<'de> Deserialize<'de> for RacePaces {
    /// Also reads the one 10 km pace of the settings files up to 0.4.1.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Each([Option<u16>; 5]),
            TenKm(Option<u16>),
        }
        Ok(match Stored::deserialize(deserializer)? {
            Stored::Each(paces) => Self(paces),
            Stored::TenKm(secs) => {
                let mut paces = Self::default();
                paces.set(Race::TenKm, secs.map(Pace::from_secs_per_km));
                paces
            }
        })
    }
}

impl RacePaces {
    /// The pace set for `race`.
    #[must_use]
    pub fn get(&self, race: Race) -> Option<Pace> {
        self.0[race.index()].map(Pace::from_secs_per_km)
    }

    /// Sets or clears the pace of `race`.
    pub fn set(&mut self, race: Race, pace: Option<Pace>) {
        self.0[race.index()] = pace.map(Pace::secs_per_km);
    }

    /// The paces inside the accepted range; the others are dropped.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let (low, high) = PACE_BOUNDS;
        Self(
            self.0
                .map(|pace| pace.filter(|secs| (low..=high).contains(secs))),
        )
    }

    /// What `race` would be run at, from a pace that is set (the 10 km pace first), else from
    /// the `threshold` pace.
    fn estimate(&self, race: Race, threshold: Option<Pace>) -> Option<Pace> {
        std::iter::once(Race::TenKm)
            .chain(Race::ALL)
            .find_map(|race| self.get(race).map(|pace| RacePace { race, pace }))
            .or_else(|| {
                threshold.map(|pace| RacePace {
                    race: Race::TenKm,
                    pace: zwo::estimate(pace),
                })
            })
            .map(|known| known.estimate(race))
    }
}

/// One change of the race pace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaceEdit {
    /// Another race; it shows the pace set for it, or an estimate.
    Race(Race),
    /// Presses of the stepper: positive is the plus button, slower.
    Step(i32),
    /// As typed, in the display unit; empty: none.
    Typed(String),
}

/// The race and its pace as a sheet or the Settings page holds them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ZwiftPace {
    /// The race chosen.
    pub race: Race,
    /// The paces set.
    pub paces: RacePaces,
    /// The user emptied the field: no estimate takes its place.
    cleared: bool,
    threshold: Option<Pace>,
    /// Why the last typed text was refused; empty: it was not.
    pub error: String,
}

impl ZwiftPace {
    /// `race` with the stored `paces`; an estimate may come from `threshold`.
    #[must_use]
    pub const fn new(race: Race, paces: RacePaces, threshold: Option<Pace>) -> Self {
        Self {
            race,
            paces,
            cleared: false,
            threshold,
            error: String::new(),
        }
    }

    /// The pace shown: the one set, else an estimate, else none.
    #[must_use]
    pub fn pace(&self) -> Option<Pace> {
        self.paces.get(self.race).or_else(|| {
            (!self.cleared)
                .then(|| self.paces.estimate(self.race, self.threshold))
                .flatten()
        })
    }

    /// The race with the pace shown.
    #[must_use]
    pub fn own(&self) -> Option<RacePace> {
        self.pace().map(|pace| RacePace {
            race: self.race,
            pace,
        })
    }

    /// The paces with the one shown among them, to be stored.
    #[must_use]
    pub fn accepted(&self) -> RacePaces {
        let mut paces = self.paces;
        paces.set(self.race, self.pace());
        paces
    }

    /// Applies one change. A refused text changes nothing and leaves its reason.
    pub fn edit(&mut self, edit: &PaceEdit, units: Units) {
        self.error.clear();
        let (low, high) = PACE_BOUNDS;
        let next = match edit {
            PaceEdit::Race(race) => {
                self.race = *race;
                self.cleared = false;
                return;
            }
            PaceEdit::Step(steps) => Some(self.pace().map_or(START, |pace| {
                let next = stepped(pace, *steps, units).clamp(low.into(), high.into());
                u16::try_from(next).unwrap_or(START)
            })),
            PaceEdit::Typed(text) if text.trim().is_empty() => None,
            PaceEdit::Typed(text) => match fields::parse_pace(text, units) {
                Ok(pace) if (low..=high).contains(&pace.secs_per_km()) => Some(pace.secs_per_km()),
                Ok(_) => {
                    self.error = pace_refused(units);
                    return;
                }
                Err(why) => {
                    self.error = why;
                    return;
                }
            },
        };
        self.paces.set(self.race, next.map(Pace::from_secs_per_km));
        self.cleared = next.is_none();
    }

    /// "4:20" in the display unit; empty: none.
    #[must_use]
    pub fn text(&self, units: Units) -> String {
        self.pace()
            .map(|pace| fields::pace_text(pace, units))
            .unwrap_or_default()
    }

    /// The line under the pace.
    #[must_use]
    pub fn note(&self) -> &str {
        if !self.error.is_empty() {
            &self.error
        } else if self.pace().is_none() {
            PACE_MISSING
        } else if self.paces.get(self.race).is_none() {
            PACE_ESTIMATED
        } else {
            PACE_SAVED
        }
    }
}

/// The export sheet: which kind of file, and the pace one of them needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatSheet {
    /// What is exported, never empty.
    pub workouts: Vec<Workout>,
    /// The ticked keys to go back to on Cancel, when it came from the selection.
    pub back: Option<Vec<String>>,
    /// A `.zwo` file rather than the app's own.
    pub zwo: bool,
    /// The kind of file was chosen before the sheet: it asks only for the pace.
    pub only_zwo: bool,
    /// The pace shown.
    pub zwift_pace: ZwiftPace,
}

impl FormatSheet {
    /// The sheet for `workouts`: at first the app's own file, which keeps everything.
    #[must_use]
    pub const fn new(
        workouts: Vec<Workout>,
        back: Option<Vec<String>>,
        zwift_pace: ZwiftPace,
    ) -> Self {
        Self {
            zwo: false,
            only_zwo: false,
            workouts,
            back,
            zwift_pace,
        }
    }

    /// The sheet for a `.zwo` file of `workout`, without another kind to choose.
    #[must_use]
    pub fn only_zwo(workout: Workout, zwift_pace: ZwiftPace) -> Self {
        Self {
            zwo: true,
            only_zwo: true,
            ..Self::new(vec![workout], None, zwift_pace)
        }
    }

    /// Whether a `.zwo` file can hold the choice.
    #[must_use]
    pub const fn can_zwo(&self) -> bool {
        self.workouts.len() == 1
    }

    /// Whether "Export" can go ahead.
    #[must_use]
    pub fn can_export(&self) -> bool {
        !self.zwo || self.zwift_pace.pace().is_some()
    }

    /// "“Hills”", "“Hills” to Zwift", "3 workouts".
    #[must_use]
    pub fn title(&self) -> String {
        match self.workouts.as_slice() {
            [one] if self.only_zwo => format!("“{}” to Zwift", one.name),
            [one] => format!("“{}”", one.name),
            more => format!("{} workouts", more.len()),
        }
    }

    /// What the chosen kind of file means for the workouts; empty: nothing to say.
    #[must_use]
    pub fn note(&self) -> String {
        match self.workouts.as_slice() {
            [one] if self.zwo => {
                let mut changes = zwo::changes(one);
                if uses_zones(&one.blocks) {
                    changes.push(ZONES_FIXED);
                }
                if uses_no_target(&one.blocks) {
                    changes.push(NO_TARGET_FIXED);
                }
                changes.join(" ")
            }
            [_] => OWN_FORMAT.to_owned(),
            _ => ONE_EACH.to_owned(),
        }
    }
}

/// The `.zwo` file behind the import sheet: its speeds follow the pace shown there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZwoReview {
    /// The file as read.
    pub file: Zwo,
    /// The pace shown.
    pub zwift_pace: ZwiftPace,
}

impl ZwoReview {
    /// The file's workout at the pace shown; without one it cannot be imported yet.
    #[must_use]
    pub fn workouts(&self) -> WorkoutFile {
        let blocks = self
            .zwift_pace
            .own()
            .ok_or_else(|| "its speeds need your Zwift pace, set it above".to_owned())
            .and_then(|own| self.file.blocks(own));
        let name = if self.file.name.is_empty() {
            "Workout".to_owned()
        } else {
            self.file.name.clone()
        };
        WorkoutFile {
            workouts: vec![Incoming {
                name,
                blocks,
                paced: None,
            }],
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::model::settings::Settings;

    fn read(json: &str) -> RacePaces {
        serde_json::from_str(json).expect("readable")
    }

    #[test]
    fn the_one_pace_of_an_older_settings_file_is_the_ten_km_pace() {
        assert_eq!(
            read("260").get(Race::TenKm),
            Some(Pace::from_secs_per_km(260))
        );
        assert_eq!(read("260").get(Race::Half), None);
        assert_eq!(read("null"), RacePaces::default());
    }

    #[test]
    fn the_paces_survive_the_settings_file_and_bad_ones_are_dropped() {
        let paces = read("[149,150,null,900,901]");
        let text = serde_json::to_string(&paces).expect("written");
        assert_eq!(read(&text), paces);
        assert_eq!(paces.sanitized(), read("[null,150,null,900,null]"));
    }

    #[test]
    fn a_settings_file_with_the_old_key_keeps_its_pace() {
        let old: Settings = serde_json::from_str("{\"zwo-pace\":260}").expect("readable");
        assert_eq!(old.zwo_race, Race::TenKm);
        assert_eq!(*old.zwo_paces, read("260"));
        let text = serde_json::to_string(&old).expect("written");
        let again: Settings = serde_json::from_str(&text).expect("readable");
        assert_eq!(again, old);
    }
}
