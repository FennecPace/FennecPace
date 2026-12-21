//! `.zwo` workout files in the library (setting [`Settings::zwo_workouts`], off at first): the
//! runner's 10 km pace they need, and the export sheet that asks for the format.
//!
//! The pace has one stored value ([`Settings::zwo_pace`]). The Settings page, the export sheet
//! and the import sheet all show and change it: a sheet starts from the stored value, or from
//! an estimate when there is only a threshold pace, and stores what it shows when the user
//! exports or imports. Cancel stores nothing.
//!
//! [`Settings::zwo_workouts`]: crate::model::settings::Settings::zwo_workouts
//! [`Settings::zwo_pace`]: crate::model::settings::Settings::zwo_pace

use fennecpace_core::units::Pace;
use fennecpace_core::workout::model::Workout;

use crate::model::fields;
use crate::model::pace_zones::PACE_STEP_S;
use crate::model::types::Units;
use crate::workout_file::{Incoming, WorkoutFile};
use crate::zwo::{self, PACE_BOUNDS, Zwo};

/// The pace the stepper starts from when there is neither a stored one nor an estimate:
/// 7:00 /km, slow on purpose as the threshold pace's.
const START: u16 = 420;

/// Shown when a file arrives while the setting is off.
pub const ZWO_OFF: &str =
    "This is a Zwift workout file. Switch on “Zwift workouts” in Settings, Data, to import it.";

/// Said when a typed pace lies outside the accepted range.
pub const PACE_REFUSED: &str = "A 10 km pace lies between 2:30 and 15:00 per kilometre.";

const PACE_MISSING: &str = "Set the 10 km pace of your Zwift profile first.";
const PACE_ESTIMATED: &str =
    "Estimated from your threshold pace. Set it to the 10 km pace of your Zwift profile.";
const PACE_SAVED: &str = "Has to match your Zwift profile, or every speed is off.";

/// Why several workouts cannot go into this kind of file.
const ONE_EACH: &str = "A Zwift file holds one workout: export them one by one.";
const OWN_FORMAT: &str = "For another FennecPace. Keeps everything.";
const ALL_CARRIED: &str = "Pace zones become fixed speeds.";

/// One change of the 10 km pace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaceEdit {
    /// Presses of the stepper: positive is the plus button, slower.
    Step(i32),
    /// As typed, in the display unit; empty: none.
    Typed(String),
}

/// The 10 km pace as a sheet or the Settings page holds it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TenKm {
    /// The pace, if there is one.
    pub pace: Option<Pace>,
    /// It is the estimate, not touched yet.
    estimated: bool,
    /// Why the last typed text was refused; empty: it was not.
    pub error: String,
}

impl TenKm {
    /// The stored pace, else the estimate from `threshold`, else none.
    #[must_use]
    pub fn new(stored: Option<u16>, threshold: Option<Pace>) -> Self {
        let stored = stored.map(Pace::from_secs_per_km);
        let estimate = threshold.map(zwo::estimate);
        Self {
            pace: stored.or(estimate),
            estimated: stored.is_none() && estimate.is_some(),
            error: String::new(),
        }
    }

    /// Applies one change. A refused text changes nothing and leaves its reason.
    pub fn edit(&mut self, edit: &PaceEdit, units: Units) {
        self.error.clear();
        let (low, high) = PACE_BOUNDS;
        let next = match edit {
            PaceEdit::Step(steps) => Some(self.pace.map_or(START, |pace| {
                let next = i32::from(pace.secs_per_km())
                    .saturating_add(steps.saturating_mul(PACE_STEP_S))
                    .clamp(low.into(), high.into());
                u16::try_from(next).unwrap_or(START)
            })),
            PaceEdit::Typed(text) if text.trim().is_empty() => None,
            PaceEdit::Typed(text) => match fields::parse_pace(text, units) {
                Ok(pace) if (low..=high).contains(&pace.secs_per_km()) => Some(pace.secs_per_km()),
                Ok(_) => {
                    PACE_REFUSED.clone_into(&mut self.error);
                    return;
                }
                Err(why) => {
                    self.error = why;
                    return;
                }
            },
        };
        self.pace = next.map(Pace::from_secs_per_km);
        self.estimated = false;
    }

    /// "4:20" in the display unit; empty: none.
    #[must_use]
    pub fn text(&self, units: Units) -> String {
        self.pace
            .map(|pace| fields::pace_text(pace, units))
            .unwrap_or_default()
    }

    /// The line under the pace.
    #[must_use]
    pub fn note(&self) -> &str {
        if !self.error.is_empty() {
            &self.error
        } else if self.pace.is_none() {
            PACE_MISSING
        } else if self.estimated {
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
    /// The pace shown.
    pub ten_km: TenKm,
}

impl FormatSheet {
    /// The sheet for `workouts`: at first `.zwo` for one workout, the app's own file for more.
    #[must_use]
    pub const fn new(workouts: Vec<Workout>, back: Option<Vec<String>>, ten_km: TenKm) -> Self {
        Self {
            zwo: workouts.len() == 1,
            workouts,
            back,
            ten_km,
        }
    }

    /// Whether a `.zwo` file can hold the choice.
    #[must_use]
    pub const fn can_zwo(&self) -> bool {
        self.workouts.len() == 1
    }

    /// Whether "Export" can go ahead.
    #[must_use]
    pub const fn can_export(&self) -> bool {
        !self.zwo || self.ten_km.pace.is_some()
    }

    /// "“Hills”", "3 workouts".
    #[must_use]
    pub fn title(&self) -> String {
        match self.workouts.as_slice() {
            [one] => format!("“{}”", one.name),
            more => format!("{} workouts", more.len()),
        }
    }

    /// What the chosen kind of file means for the workouts.
    #[must_use]
    pub fn note(&self) -> String {
        match self.workouts.as_slice() {
            [one] if self.zwo => {
                let changes = zwo::changes(one);
                if changes.is_empty() {
                    ALL_CARRIED.to_owned()
                } else {
                    changes.join(" ")
                }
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
    pub ten_km: TenKm,
}

impl ZwoReview {
    /// The file's workout at the pace shown; without one it cannot be imported yet.
    #[must_use]
    pub fn workouts(&self) -> WorkoutFile {
        let blocks = self
            .ten_km
            .pace
            .ok_or_else(|| "its speeds need your 10 km pace, set it above".to_owned())
            .and_then(|pace| self.file.blocks(pace));
        let name = if self.file.name.is_empty() {
            "Workout".to_owned()
        } else {
            self.file.name.clone()
        };
        WorkoutFile {
            workouts: vec![Incoming { name, blocks }],
        }
    }
}
