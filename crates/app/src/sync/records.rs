//! What a workout, a run and a setting look like on the sync server: the content of a
//! [`fennecpace_sync::protocol::Record`].
//!
//! - A workout: `{"blocks": [...], "name": "...", "version": 1}`, the blocks as `workouts.json`
//!   writes them. Without its id, so the same workout saved on two devices under two ids is
//!   recognised. A pace zone step carries the speed of its zone only where the zone is unknown;
//!   otherwise a fixed one, so that changing a zone does not change every workout that uses it.
//! - A run: its file ([`crate::persist::runs`]), series included, as it is.
//! - A setting: its value in `settings.json`, one record per key in [`SETTINGS`].
//!
//! Workouts and settings are written in one canonical form (keys in order, no spaces): two
//! devices that have the same thing give the same text. Content that this version would not
//! write back exactly as it came is not taken ([`workout`], [`with_setting`]): a newer version
//! wrote it, and taking it would lose what is not understood here.

use fennecpace_core::session::RunId;
use fennecpace_core::units::Speed;
use fennecpace_core::workout::model::{Target, Workout, WorkoutId};
use fennecpace_core::workout::zones::ZoneRef;
use fennecpace_sync::protocol::{Key, kind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::fields::MAX_NAME_CHARS;
use crate::model::history::RunInfo;
use crate::model::settings::Settings;
use crate::persist::runs;
use crate::persist::workouts::{BlockDto, FORMAT_VERSION, block, block_dto, version_for};
use crate::workout_file::check_blocks;

/// The settings that are the same on every device, by their key in `settings.json`.
pub const SETTINGS: [&str; 27] = [
    "units",
    "auto-lap",
    "auto-lap-custom-m",
    "lap-sound",
    "auto-lap-in-workouts",
    "countdown-beeps",
    "sounds",
    "voice-cues",
    "voice-messages",
    "keep-screen-on",
    "gentle-stop",
    "gentle-stop-speed",
    "export-fit-on-finish",
    CAP_SPEED,
    CAP_INCLINE,
    "incline-step",
    RAMP_RATE,
    "ramp-lead",
    "heart-rate-sensors",
    "heart-rate-zones",
    "hr-zones",
    "pace-zones",
    "zwo-workouts",
    "zwo-race",
    "zwo-paces",
    "quick-speeds",
    "quick-inclines",
];

/// The settings that belong to one device: what it can do, how its screen is, what was agreed
/// to on it.
pub const DEVICE_SETTINGS: [&str; 14] = [
    "version",
    "volume",
    "voice",
    "pin-app",
    "density",
    "features",
    "features-off",
    "hr-sensor",
    "map-pictures",
    "record-logs",
    "workout-profile-collapsed",
    "foot-pod",
    "check-updates",
    "safety-notice",
];

/// The speed limit: raised only with the user's agreement on each device.
pub const CAP_SPEED: &str = "cap-speed";
/// The incline limit, likewise.
pub const CAP_INCLINE: &str = "cap-incline";

/// The setting for how fast the belt changes its speed.
pub const RAMP_RATE: &str = "ramp-rate";

/// The speed a step of a known zone has in a record: 1 km/h. Whoever knows the zone puts its
/// speed there.
const ZONE_SPEED: Speed = Speed::from_centi_kmh(100);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkoutDto {
    version: u32,
    name: String,
    blocks: Vec<BlockDto>,
}

/// The key of a workout.
#[must_use]
pub fn workout_key(id: WorkoutId) -> Key {
    Key::new(kind::WORKOUT, format!("{:032x}", id.as_u128()))
}

/// The key of a run.
#[must_use]
pub fn run_key(id: RunId) -> Key {
    Key::new(kind::RUN, format!("{:032x}", id.as_u128()))
}

/// The number in the key of a workout or a run.
fn number(key: &Key, of: &str) -> Option<u128> {
    (key.kind == of && key.id.len() == 32)
        .then(|| u128::from_str_radix(&key.id, 16).ok())
        .flatten()
        // As this device writes it: no second key for the same thing.
        .filter(|number| format!("{number:032x}") == key.id)
}

/// The workout a key names.
#[must_use]
pub fn workout_id(key: &Key) -> Option<WorkoutId> {
    number(key, kind::WORKOUT).map(WorkoutId::from_u128)
}

/// The run a key names.
#[must_use]
pub fn run_id(key: &Key) -> Option<RunId> {
    number(key, kind::RUN).map(RunId::from_u128)
}

/// JSON text in the canonical form.
fn canonical(value: impl Serialize) -> Option<String> {
    // Through `Value`, whose maps are in the order of their keys.
    serde_json::to_value(value).ok().map(|v| v.to_string())
}

/// The content of a workout's record; `known` tells the zones this device has.
#[must_use]
pub fn workout_body(workout: &Workout, known: impl Fn(ZoneRef) -> bool) -> Option<String> {
    let mut blocks = workout.clone();
    for step in blocks.steps_mut() {
        if let Target::Zone { zone, speed } = &mut step.target
            && known(*zone)
        {
            *speed = ZONE_SPEED;
        }
    }
    canonical(WorkoutDto {
        version: version_for(std::iter::once(blocks.blocks.as_slice())),
        name: workout.name.clone(),
        blocks: blocks.blocks.iter().map(block_dto).collect(),
    })
}

/// The workout in a record, under `id`; `None`: not one this version can take whole.
#[must_use]
pub fn workout(id: WorkoutId, body: &str) -> Option<Workout> {
    let dto: WorkoutDto = serde_json::from_str(body).ok()?;
    if dto.version > FORMAT_VERSION {
        return None;
    }
    let blocks = dto
        .blocks
        .into_iter()
        .map(block)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let name_fits = !dto.name.trim().is_empty() && dto.name.chars().count() <= MAX_NAME_CHARS;
    let workout = Workout {
        id,
        name: dto.name,
        blocks,
    };
    let takes = name_fits
        && check_blocks(&workout.blocks).is_ok()
        && workout_body(&workout, |_| false).as_deref() == Some(body);
    takes.then_some(workout)
}

/// The settings that are the same everywhere, as records.
#[must_use]
pub fn settings(settings: &Settings) -> Vec<(Key, String)> {
    let Ok(Value::Object(all)) = serde_json::to_value(settings) else {
        return Vec::new();
    };
    SETTINGS
        .iter()
        .filter_map(|name| Some((Key::new(kind::SETTING, *name), all.get(*name)?.to_string())))
        .collect()
}

/// `settings` with the value of one record; `None`: a setting this version does not have, or a
/// value it would not keep as it is.
#[must_use]
pub fn with_setting(settings: &Settings, key: &Key, body: &str) -> Option<Settings> {
    let name = key.id.as_str();
    if key.kind != kind::SETTING || !SETTINGS.contains(&name) {
        return None;
    }
    let Ok(Value::Object(mut all)) = serde_json::to_value(settings) else {
        return None;
    };
    all.insert(name.to_owned(), serde_json::from_str(body).ok()?);
    let changed = serde_json::from_value::<Settings>(Value::Object(all.clone()))
        .ok()?
        .sanitized();
    // Nothing else moved with it, and the value is what it was.
    let value = all.get(name)?.to_string();
    let now = serde_json::to_value(&changed).ok()?;
    (value == body && now.as_object() == Some(&all)).then_some(changed)
}

/// A limit in a record that is above this device's: the setting's value in the record. How fast
/// the belt may change its speed is one of them.
#[must_use]
pub fn raises_a_limit(settings: &Settings, key: &Key, body: &str) -> Option<i64> {
    if key.kind != kind::SETTING {
        return None;
    }
    let now = match key.id.as_str() {
        CAP_SPEED => i64::from(settings.cap_speed),
        CAP_INCLINE => i64::from(settings.cap_incline),
        RAMP_RATE => i64::from(settings.ramp_rate),
        _ => return None,
    };
    body.parse().ok().filter(|asked| *asked > now)
}

/// The run in a record; `None`: not one this version can read, or not the run of its key.
#[must_use]
pub fn run(id: RunId, body: &str) -> Option<RunInfo> {
    // Read whole: a damaged series is found here, not when the user opens the run.
    let info = runs::from_text(body).ok()?.ok()?.info;
    (info.id == id && !info.simulated).then_some(info)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::collections::BTreeSet;
    use std::time::Duration;

    use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind};
    use fennecpace_core::workout::zones::ZoneKey;

    use super::*;

    const ID: WorkoutId = WorkoutId::from_u128(7);

    fn with_target(target: Target) -> Workout {
        Workout {
            id: ID,
            name: "Intervals".to_owned(),
            blocks: vec![Block::Step(Step {
                kind: StepKind::Work,
                end: StepEnd::Time(Duration::from_secs(60)),
                target,
                incline: None,
                note: None,
                route: None,
            })],
        }
    }

    #[test]
    fn every_setting_is_either_shared_or_the_devices_own() {
        let Ok(Value::Object(all)) = serde_json::to_value(Settings::default()) else {
            unreachable!("settings are an object");
        };
        let fields: BTreeSet<&str> = all.keys().map(String::as_str).collect();
        let listed: Vec<&str> = SETTINGS.iter().chain(&DEVICE_SETTINGS).copied().collect();
        assert_eq!(
            fields,
            listed.iter().copied().collect(),
            "a new setting goes into one of the two lists"
        );
        assert_eq!(listed.len(), fields.len(), "and into one only");
        for (key, _) in settings(&Settings::default()) {
            assert!(key.is_valid(), "{key:?}");
        }
    }

    #[test]
    fn every_setting_reads_back_and_changes_nothing_else() {
        let changed = Settings {
            cap_speed: 1400,
            lap_sound: false,
            quick_speeds: vec![500, 800, 1100],
            ..Settings::default()
        };
        let mut other = Settings {
            density: crate::model::Density::Compact,
            ..Settings::default()
        };
        for (key, body) in settings(&changed) {
            other = with_setting(&other, &key, &body).expect("taken");
        }
        assert_eq!(
            other,
            Settings {
                density: crate::model::Density::Compact,
                ..changed
            }
        );
    }

    #[test]
    fn a_setting_this_version_would_not_keep_is_not_taken() {
        let now = Settings::default();
        for (name, body) in [
            ("a-newer-setting", "true"),
            ("density", "\"compact\""),
            ("units", "\"nautical\""),
            ("units", "{"),
            ("cap-speed", "65535"),
            ("cap-speed", " 1200"),
            ("ramp-rate", "0"),
            ("quick-speeds", "[]"),
            ("quick-speeds", "[800, 500, 1100]"),
        ] {
            let key = Key::new(kind::SETTING, name);
            assert!(with_setting(&now, &key, body).is_none(), "{name} {body}");
        }
    }

    #[test]
    fn only_a_higher_limit_needs_the_users_agreement() {
        let now = Settings {
            cap_speed: 1400,
            cap_incline: 100,
            ..Settings::default()
        };
        let asked = |name, body| raises_a_limit(&now, &Key::new(kind::SETTING, name), body);
        assert_eq!(asked(CAP_SPEED, "1401"), Some(1401));
        assert_eq!(asked(CAP_SPEED, "1400"), None);
        assert_eq!(asked(CAP_SPEED, "1399"), None);
        assert_eq!(asked(CAP_INCLINE, "101"), Some(101));
        assert_eq!(asked(CAP_INCLINE, "100"), None);
        assert_eq!(asked(RAMP_RATE, "101"), Some(101));
        assert_eq!(asked(RAMP_RATE, "100"), None);
        assert_eq!(asked("gentle-stop-speed", "600"), None);
    }

    #[test]
    fn a_workout_reads_back_and_its_id_is_not_in_it() {
        let workout_here = with_target(Target::Speed(Speed::from_centi_kmh(1200)));
        let body = workout_body(&workout_here, |_| true).expect("written");
        assert_eq!(workout(ID, &body), Some(workout_here.clone()));
        let twin = Workout {
            id: WorkoutId::from_u128(8),
            ..workout_here
        };
        assert_eq!(workout_body(&twin, |_| true), Some(body));
    }

    #[test]
    fn the_speed_of_a_known_zone_is_not_part_of_a_workout() {
        let zone = ZoneRef::Builtin(ZoneKey::from_key("threshold").expect("a zone"));
        let at = |speed| {
            with_target(Target::Zone {
                zone,
                speed: Speed::from_centi_kmh(speed),
            })
        };
        assert_eq!(
            workout_body(&at(1000), |_| true),
            workout_body(&at(1100), |_| true)
        );
        assert_ne!(
            workout_body(&at(1000), |_| false),
            workout_body(&at(1100), |_| false)
        );
        let body = workout_body(&at(1000), |_| true).expect("written");
        assert_eq!(workout(ID, &body), Some(at(100)));
    }

    #[test]
    fn a_workout_of_a_newer_version_is_not_taken() {
        let body = workout_body(&with_target(Target::Keep), |_| true).expect("written");
        assert!(workout(ID, &body).is_some());
        for bad in [
            body.replace("\"version\":1", "\"version\":6"),
            body.replace("\"version\":1", "\"version\":1,\"colour\":\"red\""),
            body.replace("\"kind\":\"work\"", "\"kind\":\"swim\""),
            body.replace("Intervals", ""),
            body.replace("Intervals", &"x".repeat(MAX_NAME_CHARS + 1)),
            format!(" {body}"),
            String::new(),
        ] {
            assert_ne!(bad, body);
            assert!(workout(ID, &bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn keys_read_back_and_foreign_ones_do_not() {
        assert_eq!(workout_id(&workout_key(ID)), Some(ID));
        let run = RunId::from_u128(u128::MAX);
        assert_eq!(run_id(&run_key(run)), Some(run));
        assert_eq!(run_id(&workout_key(ID)), None);
        for bad in ["", "7", &"F".repeat(32), &"g".repeat(32)] {
            assert_eq!(run_id(&Key::new(kind::RUN, bad)), None, "{bad}");
        }
    }
}
