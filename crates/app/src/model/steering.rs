//! What the control test found out about one treadmill, and how it steers the app.
//!
//! The facts are kept per saved treadmill (`devices.json`) and, for the simulated one, until the
//! app closes or another simulated machine is chosen. They are tied to what the machine says
//! about itself ([`machine_mark`]): when that changes they are dropped, because they were found
//! on something else.
//!
//! They reach the belt only as [`Habits`], which the belt controller applies within its own
//! rules: no fact raises a limit, changes a Stop or answers a reconnect question.

use std::fmt::Write as _;
use std::time::Duration;

pub use fennecpace_core::control::belt::{Habits, PROBE_STEP, StartWay};
use fennecpace_ftms::session::{Capabilities, RangeReport};

/// Longest spacing that is ever used, whatever a stored file says.
const LONGEST_SPACING: Duration = Duration::from_secs(3);

/// What is known about a treadmill from a control test. `None`: not found out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlFacts {
    /// What the machine said about itself when this was found, see [`machine_mark`].
    pub machine: String,
    /// The start sequence that moved the belt.
    pub start: Option<StartWay>,
    /// Control is given only while the belt runs.
    pub needs_running_belt: Option<bool>,
    /// Pause stops the belt. Whether it moves again after that is a step of the report only.
    pub pause: Option<bool>,
    /// The shortest time between two targets that worked, in ms.
    pub spacing_ms: Option<u16>,
    /// The belt followed a speed although control was refused.
    pub obeys_despite_refusal: Option<bool>,
    /// The user allowed the app to command it all the same.
    pub despite_refusal_allowed: bool,
}

impl ControlFacts {
    /// Takes over what a new test found. What it did not find out stays. The user's permission
    /// ends when the machine did not obey any more.
    pub fn merge(&mut self, found: &Self) {
        if self.machine != found.machine {
            *self = Self::default();
        }
        self.machine.clone_from(&found.machine);
        self.start = found.start.or(self.start);
        self.needs_running_belt = found.needs_running_belt.or(self.needs_running_belt);
        self.pause = found.pause.or(self.pause);
        self.spacing_ms = found.spacing_ms.or(self.spacing_ms);
        self.obeys_despite_refusal = found.obeys_despite_refusal.or(self.obeys_despite_refusal);
        if self.obeys_despite_refusal != Some(true) {
            self.despite_refusal_allowed = false;
        }
    }

    /// Whether anything was found out.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start.is_none()
            && self.needs_running_belt.is_none()
            && self.pause.is_none()
            && self.spacing_ms.is_none()
            && self.obeys_despite_refusal.is_none()
    }

    /// Whether the app commands this machine although it refuses control.
    #[must_use]
    pub fn commands_despite_refusal(&self) -> bool {
        self.despite_refusal_allowed && self.obeys_despite_refusal == Some(true)
    }

    /// The facts as the belt controller takes them.
    #[must_use]
    pub fn habits(&self) -> Habits {
        Habits {
            start: match self.start {
                // Start alone works. The lowest speed that follows if the belt still stands
                // after a while does no harm and may help on a bad day.
                None | Some(StartWay::Unknown | StartWay::Start) => StartWay::Unknown,
                Some(way) => way,
            },
            pause: self.pause != Some(false),
            spacing: self.spacing_ms.map_or(Duration::ZERO, |ms| {
                Duration::from_millis(u64::from(ms)).min(LONGEST_SPACING)
            }),
            despite_refusal: self.commands_despite_refusal(),
        }
    }
}

/// The name of a start sequence, in the report and in `devices.json`.
#[must_use]
pub const fn way_name(way: StartWay) -> &'static str {
    match way {
        StartWay::Unknown => "unknown",
        StartWay::Start => "start",
        StartWay::StartThenSpeed => "start-then-speed",
        StartWay::Speed => "speed",
        StartWay::SpeedThenStart => "speed-then-start",
    }
}

/// The start sequence with this name; `None` for one this version does not know.
#[must_use]
pub fn way_of(name: &str) -> Option<StartWay> {
    [
        StartWay::Start,
        StartWay::StartThenSpeed,
        StartWay::Speed,
        StartWay::SpeedThenStart,
    ]
    .into_iter()
    .find(|way| way_name(*way) == name)
}

/// What the machine says about itself, as one line to compare: the feature value, whether its
/// control point and status work, and its ranges. `None` if something could not be read on this
/// link: then nothing can be said about a change.
#[must_use]
pub fn machine_mark(caps: &Capabilities) -> Option<String> {
    let mut mark = String::from("feature=");
    for octet in caps.feature?.encode() {
        let _infallible = write!(mark, "{octet:02x}");
    }
    let _infallible = write!(
        mark,
        ";control={};status={}",
        u8::from(caps.control_point),
        u8::from(caps.status)
    );
    let speed = match caps.speed_range {
        RangeReport::Valid(r) => format!("{}..{}/{}", r.minimum(), r.maximum(), r.increment()),
        RangeReport::Invalid {
            minimum,
            maximum,
            increment,
        } => format!("{minimum}..{maximum}/{increment}"),
        RangeReport::Absent | RangeReport::Malformed => "none".to_owned(),
    };
    let incline = match caps.inclination_range {
        RangeReport::Valid(r) => format!("{}..{}/{}", r.minimum(), r.maximum(), r.increment()),
        RangeReport::Invalid {
            minimum,
            maximum,
            increment,
        } => format!("{minimum}..{maximum}/{increment}"),
        RangeReport::Absent | RangeReport::Malformed => "none".to_owned(),
    };
    let _infallible = write!(mark, ";speed={speed};incline={incline}");
    Some(mark)
}

/// The facts in plain words, one line each, for the result of the test and the Devices page.
#[must_use]
pub fn lines(facts: &ControlFacts) -> Vec<(&'static str, &'static str)> {
    let mut lines = Vec::new();
    if let Some(way) = facts.start {
        lines.push((
            "Start",
            match way {
                StartWay::Unknown | StartWay::Start => "Start moves the belt",
                StartWay::StartThenSpeed => "Needs a speed after Start",
                StartWay::Speed => "A speed starts the belt",
                StartWay::SpeedThenStart => "Needs a speed before Start",
            },
        ));
    }
    if let Some(needs) = facts.needs_running_belt {
        lines.push((
            "Control",
            if needs {
                "Only while the belt runs"
            } else {
                "Also while the belt stands"
            },
        ));
    }
    if let Some(works) = facts.pause {
        lines.push((
            "Pause",
            if works {
                "Pause stops the belt"
            } else {
                "Not used, holds the timer only"
            },
        ));
    }
    if let Some(ms) = facts.spacing_ms {
        lines.push((
            "Time between commands",
            match ms {
                0..=250 => "250 ms or less",
                251..=500 => "500 ms",
                501..=1000 => "1 s",
                1001..=2000 => "2 s",
                _ => "3 s",
            },
        ));
    }
    if let Some(obeys) = facts.obeys_despite_refusal {
        lines.push((
            "Without control",
            match (obeys, facts.despite_refusal_allowed) {
                (true, true) => "Followed a speed, commands allowed",
                (true, false) => "Followed a speed, commands not allowed",
                (false, _) => "Did not follow a speed",
            },
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found() -> ControlFacts {
        ControlFacts {
            machine: "a".to_owned(),
            obeys_despite_refusal: Some(true),
            ..ControlFacts::default()
        }
    }

    #[test]
    fn a_permission_needs_a_machine_that_obeyed() {
        let mut facts = found();
        assert!(!facts.habits().despite_refusal, "not allowed yet");
        facts.despite_refusal_allowed = true;
        assert!(facts.habits().despite_refusal);
        // The next test found that it does not obey any more.
        facts.merge(&ControlFacts {
            obeys_despite_refusal: Some(false),
            ..found()
        });
        assert!(!facts.despite_refusal_allowed);
        assert!(!facts.habits().despite_refusal);
        // A file that says "allowed" without a test behind it allows nothing.
        let edited = ControlFacts {
            despite_refusal_allowed: true,
            ..ControlFacts::default()
        };
        assert!(!edited.habits().despite_refusal);
    }

    #[test]
    fn a_new_test_keeps_what_it_did_not_look_at() {
        let mut facts = ControlFacts {
            start: Some(StartWay::Speed),
            pause: Some(false),
            ..found()
        };
        facts.merge(&ControlFacts {
            pause: Some(true),
            ..found()
        });
        assert_eq!(
            (facts.start, facts.pause),
            (Some(StartWay::Speed), Some(true))
        );
        // Another machine: nothing of the old one stays.
        facts.merge(&ControlFacts {
            machine: "b".to_owned(),
            ..ControlFacts::default()
        });
        assert_eq!(facts.start, None);
    }

    #[test]
    fn a_stored_spacing_is_bounded() {
        let facts = ControlFacts {
            spacing_ms: Some(u16::MAX),
            ..ControlFacts::default()
        };
        assert_eq!(facts.habits().spacing, LONGEST_SPACING);
    }

    #[test]
    fn start_names_round_trip_and_an_unknown_one_is_none() {
        for way in [
            StartWay::Start,
            StartWay::StartThenSpeed,
            StartWay::Speed,
            StartWay::SpeedThenStart,
        ] {
            assert_eq!(way_of(way_name(way)), Some(way));
        }
        assert_eq!(way_of("by-magic"), None);
    }
}
