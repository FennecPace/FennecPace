//! The Bluetooth devices the user has connected, on disk: `devices.json` next to the settings
//! file. It holds platform ids and names of the user's own devices and stays on this device;
//! nothing reads it but the app (the check report is built from a scan, never from this file).
//!
//! Format, version 1:
//!
//! ```json
//! {"version": 1, "devices": [
//!   {"id": "<platform id>", "kind": "treadmill", "name": "Treadmill", "last-used-ms": 1796774400000,
//!    "machine": {"data": "yes", "speed-target": "yes", "incline-target": "no",
//!                "start-stop": "unknown", "status-events": "yes",
//!                "speed-min-centi-kmh": 100, "speed-max-centi-kmh": 2000, "speed-step-centi-kmh": 10,
//!                "incline-min-deci-percent": 0, "incline-max-deci-percent": 150,
//!                "incline-step-deci-percent": 5, "firmware": ""},
//!    "control-granted": true,
//!    "control-test": {"machine": "feature=...", "start": "start-then-speed",
//!                     "needs-running-belt": false, "pause": true, "spacing-ms": 1000,
//!                     "obeys-despite-refusal": true, "despite-refusal-allowed": false}},
//!   {"id": "<platform id>", "kind": "heart-rate-sensor", "name": "", "last-used-ms": 1796774300000,
//!    "body-sensor-location": 1}]}
//! ```
//!
//! `machine`, `control-granted` and `body-sensor-location` are what the app learned while the
//! device was connected (`crate::model::saved::Learned`); each may be left out. They are shown
//! as from the last connection and never used as the machine's range for a command.
//!
//! `control-test` is what a control test found out (`crate::model::steering::ControlFacts`). It
//! is read value by value: a value this version cannot read, of an unknown kind or name, counts
//! as not found out, and never costs the user the list or the other values.
//!
//! On load the list is cleaned as `SavedDevices::from_list` does (no empty ids, one entry per
//! id, at most `MAX_SAVED`). Keys this version does not know are ignored (and not written back):
//! an extra key never costs the user the list. A file that is not this format (not JSON, a
//! required key missing, a wrong type, an unknown `kind`) counts as corrupt as a whole: it is
//! moved aside like a corrupt settings file and the list starts empty. A `version` above
//! [`FORMAT_VERSION`] comes from a newer FennecPace: nothing is loaded and the file is never
//! overwritten this session.

use std::io;
use std::path::{Path, PathBuf};

use fennecpace_core::session::UnixMillis;
use serde::{Deserialize, Serialize};

use super::{Unread, read_text, write_atomic};
use crate::model::saved::Learned;
use crate::model::saved::{SavedDevice, SavedDevices};
use crate::model::steering::{ControlFacts, way_name, way_of};
use crate::model::types::FoundKind;
use crate::model::view::{Capabilities, Support};

/// File name inside the settings directory.
pub const FILE_NAME: &str = "devices.json";

/// The format this version writes and reads.
pub const FORMAT_VERSION: u32 = 1;

/// What loading found.
#[derive(Debug)]
pub enum Loaded {
    /// The file was read.
    Read(SavedDevices),
    /// There is no file yet: no saved devices.
    Missing,
    /// The file could not be parsed: no saved devices. It was moved to `backup`, or, if
    /// `backup` is `None`, it could not be moved and must not be overwritten.
    Corrupt {
        /// Why.
        error: String,
        /// Where the original now is.
        backup: Option<PathBuf>,
    },
    /// The file is from a newer version: not loaded, and must not be overwritten.
    Newer {
        /// The version found.
        version: u64,
    },
    /// The file exists but could not be read: must not be overwritten.
    Unreadable(io::Error),
}

#[derive(Deserialize)]
struct Envelope {
    version: u64,
}

#[derive(Serialize, Deserialize)]
struct FileDto {
    version: u32,
    devices: Vec<DeviceDto>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct DeviceDto {
    id: String,
    kind: KindDto,
    name: String,
    last_used_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    machine: Option<MachineDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    control_granted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body_sensor_location: Option<u8>,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    control_test: serde_json::Value,
}

/// What a control test found out, as JSON; null without anything.
fn facts_value(facts: &ControlFacts) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert("machine".to_owned(), facts.machine.clone().into());
    if let Some(way) = facts.start {
        map.insert("start".to_owned(), way_name(way).into());
    }
    for (key, value) in [
        ("needs-running-belt", facts.needs_running_belt),
        ("pause", facts.pause),
        ("obeys-despite-refusal", facts.obeys_despite_refusal),
    ] {
        if let Some(value) = value {
            map.insert(key.to_owned(), value.into());
        }
    }
    if let Some(ms) = facts.spacing_ms {
        map.insert("spacing-ms".to_owned(), ms.into());
    }
    map.insert(
        "despite-refusal-allowed".to_owned(),
        facts.despite_refusal_allowed.into(),
    );
    map.into()
}

fn facts_of(value: &serde_json::Value) -> Option<ControlFacts> {
    let yes_no = |key: &str| value.get(key).and_then(serde_json::Value::as_bool);
    let facts = ControlFacts {
        machine: value.get("machine")?.as_str()?.to_owned(),
        start: value
            .get("start")
            .and_then(serde_json::Value::as_str)
            .and_then(way_of),
        needs_running_belt: yes_no("needs-running-belt"),
        pause: yes_no("pause"),
        spacing_ms: value
            .get("spacing-ms")
            .and_then(serde_json::Value::as_u64)
            .and_then(|ms| u16::try_from(ms).ok()),
        obeys_despite_refusal: yes_no("obeys-despite-refusal"),
        // Only a plain yes is a permission.
        despite_refusal_allowed: yes_no("despite-refusal-allowed") == Some(true),
    };
    (!facts.is_empty()).then_some(facts)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct MachineDto {
    data: SupportDto,
    speed_target: SupportDto,
    incline_target: SupportDto,
    start_stop: SupportDto,
    status_events: SupportDto,
    speed_min_centi_kmh: i32,
    speed_max_centi_kmh: i32,
    speed_step_centi_kmh: i32,
    incline_min_deci_percent: i32,
    incline_max_deci_percent: i32,
    incline_step_deci_percent: i32,
    #[serde(default)]
    firmware: String,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum SupportDto {
    Unknown,
    Yes,
    No,
}

impl From<Support> for SupportDto {
    fn from(s: Support) -> Self {
        match s {
            Support::Unknown => Self::Unknown,
            Support::Yes => Self::Yes,
            Support::No => Self::No,
        }
    }
}

impl From<SupportDto> for Support {
    fn from(s: SupportDto) -> Self {
        match s {
            SupportDto::Unknown => Self::Unknown,
            SupportDto::Yes => Self::Yes,
            SupportDto::No => Self::No,
        }
    }
}

fn machine_dto(c: &Capabilities) -> Option<MachineDto> {
    c.known.then(|| MachineDto {
        data: c.data.into(),
        speed_target: c.speed_target.into(),
        incline_target: c.incline_target.into(),
        start_stop: c.start_stop.into(),
        status_events: c.status_events.into(),
        speed_min_centi_kmh: c.speed_min,
        speed_max_centi_kmh: c.speed_max,
        speed_step_centi_kmh: c.speed_step,
        incline_min_deci_percent: c.incline_min,
        incline_max_deci_percent: c.incline_max,
        incline_step_deci_percent: c.incline_step,
        firmware: c.firmware.clone(),
    })
}

fn machine(m: MachineDto) -> Capabilities {
    Capabilities {
        known: true,
        data: m.data.into(),
        speed_target: m.speed_target.into(),
        incline_target: m.incline_target.into(),
        start_stop: m.start_stop.into(),
        status_events: m.status_events.into(),
        speed_min: m.speed_min_centi_kmh,
        speed_max: m.speed_max_centi_kmh,
        speed_step: m.speed_step_centi_kmh,
        incline_min: m.incline_min_deci_percent,
        incline_max: m.incline_max_deci_percent,
        incline_step: m.incline_step_deci_percent,
        firmware: m.firmware,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum KindDto {
    Treadmill,
    HeartRateSensor,
}

/// The devices as the file's text.
///
/// # Errors
///
/// Serialisation failed (it does not for these types).
pub fn to_text(devices: &[SavedDevice]) -> Result<String, serde_json::Error> {
    let file = FileDto {
        version: FORMAT_VERSION,
        devices: devices
            .iter()
            .map(|d| DeviceDto {
                id: d.id.clone(),
                kind: match d.kind {
                    FoundKind::Treadmill => KindDto::Treadmill,
                    FoundKind::HeartRateSensor => KindDto::HeartRateSensor,
                },
                name: d.name.clone(),
                last_used_ms: d.last_used.0,
                machine: machine_dto(&d.learned.machine),
                control_granted: d.learned.control,
                body_sensor_location: d.learned.location,
                control_test: d
                    .learned
                    .facts
                    .as_ref()
                    .map_or(serde_json::Value::Null, facts_value),
            })
            .collect(),
    };
    serde_json::to_string_pretty(&file)
}

/// Parses the file's text. `Ok(Err(version))`: a newer format.
pub(crate) fn from_text(text: &str) -> Result<Result<SavedDevices, u64>, String> {
    let envelope: Envelope = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if envelope.version > u64::from(FORMAT_VERSION) {
        return Ok(Err(envelope.version));
    }
    if envelope.version < u64::from(FORMAT_VERSION) {
        return Err(format!("unknown version {}", envelope.version));
    }
    let file: FileDto = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let list = file
        .devices
        .into_iter()
        .map(|d| SavedDevice {
            id: d.id,
            kind: match d.kind {
                KindDto::Treadmill => FoundKind::Treadmill,
                KindDto::HeartRateSensor => FoundKind::HeartRateSensor,
            },
            name: d.name,
            last_used: UnixMillis(d.last_used_ms),
            learned: Learned {
                machine: d.machine.map(machine).unwrap_or_default(),
                control: d.control_granted,
                location: d.body_sensor_location,
                facts: facts_of(&d.control_test),
            },
        })
        .collect();
    Ok(Ok(SavedDevices::from_list(list)))
}

/// Reads and parses the file at `path`; moves a corrupt one aside.
#[must_use]
pub fn load(path: &Path) -> Loaded {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(unread) => return unread.into(),
    };
    match from_text(&text) {
        Ok(Ok(devices)) => Loaded::Read(devices),
        Ok(Err(version)) => Loaded::Newer { version },
        Err(error) => Unread::corrupt(path, error).into(),
    }
}

impl From<Unread> for Loaded {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::Missing => Self::Missing,
            Unread::Corrupt { error, backup } => Self::Corrupt { error, backup },
            Unread::Unreadable(e) => Self::Unreadable(e),
        }
    }
}

/// Writes the devices: temporary file, then rename.
///
/// # Errors
///
/// Any I/O error; the old file is then left as it was.
pub fn save(path: &Path, devices: &[SavedDevice]) -> io::Result<()> {
    write_atomic(path, &to_text(devices).map_err(io::Error::other)?)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::fs;

    use fennecpace_core::control::belt::StartWay;

    use super::*;
    use crate::model::saved::MAX_SAVED;
    use crate::persist::tests::temp_dir;

    fn two() -> Vec<SavedDevice> {
        vec![
            SavedDevice {
                id: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01".to_owned(),
                kind: FoundKind::Treadmill,
                name: "Treadmill «home»".to_owned(),
                last_used: UnixMillis(u64::MAX),
                learned: Learned {
                    machine: Capabilities {
                        known: true,
                        data: Support::Yes,
                        speed_target: Support::Yes,
                        incline_target: Support::No,
                        start_stop: Support::Unknown,
                        status_events: Support::Yes,
                        speed_min: 100,
                        speed_max: 2000,
                        speed_step: 10,
                        incline_min: -30,
                        incline_max: 150,
                        incline_step: 5,
                        firmware: "1.2.3".to_owned(),
                    },
                    control: Some(true),
                    location: None,
                    facts: Some(ControlFacts {
                        machine: "feature=00".to_owned(),
                        start: Some(StartWay::StartThenSpeed),
                        needs_running_belt: Some(false),
                        pause: Some(true),
                        spacing_ms: Some(1000),
                        obeys_despite_refusal: Some(true),
                        despite_refusal_allowed: true,
                    }),
                },
            },
            SavedDevice {
                id: "AA:BB:CC:DD:EE:02".to_owned(),
                kind: FoundKind::HeartRateSensor,
                name: String::new(),
                last_used: UnixMillis(0),
                learned: Learned {
                    location: Some(1),
                    ..Learned::default()
                },
            },
        ]
    }

    #[test]
    fn devices_round_trip() {
        let path = temp_dir().join(FILE_NAME);
        save(&path, &two()).expect("saved");
        let Loaded::Read(loaded) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(loaded.list(), two());
    }

    #[test]
    fn an_entry_without_learned_facts_loads_with_none() {
        let path = temp_dir().join(FILE_NAME);
        // As written before anything was learned, or by hand.
        fs::write(
            &path,
            r#"{"version":1,"devices":[{"id":"x","kind":"treadmill","name":"T","last-used-ms":5}]}"#,
        )
        .expect("written");
        let Loaded::Read(loaded) = load(&path) else {
            panic!("readable");
        };
        let entry = loaded.get("x").expect("loaded");
        assert_eq!(entry.learned, Learned::default());
        assert!(!entry.learned.machine.known);
        // Saved again it has no empty learned keys.
        let text = to_text(loaded.list()).expect("text");
        for key in [
            "machine",
            "control-granted",
            "body-sensor-location",
            "control-test",
        ] {
            assert!(!text.contains(key), "{key} in {text}");
        }
    }

    #[test]
    fn the_file_is_versioned_with_kebab_keys() {
        let text = to_text(&two()).expect("text");
        for key in [
            "\"version\": 1",
            "\"devices\"",
            "\"kind\": \"treadmill\"",
            "\"kind\": \"heart-rate-sensor\"",
            "\"last-used-ms\": 18446744073709551615",
            "\"speed-max-centi-kmh\": 2000",
            "\"incline-min-deci-percent\": -30",
            "\"incline-target\": \"no\"",
            "\"control-granted\": true",
            "\"body-sensor-location\": 1",
        ] {
            assert!(text.contains(key), "{key} missing in {text}");
        }
    }

    #[test]
    fn missing_file_is_empty() {
        assert!(matches!(load(&temp_dir().join(FILE_NAME)), Loaded::Missing));
    }

    #[test]
    fn an_empty_list_round_trips() {
        let path = temp_dir().join(FILE_NAME);
        save(&path, &[]).expect("saved");
        assert!(matches!(load(&path), Loaded::Read(d) if d.list().is_empty()));
    }

    #[test]
    fn unknown_keys_are_ignored_and_not_written_back() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(
            &path,
            r#"{"version":1,"extra":true,"devices":[{"id":"x","kind":"treadmill","name":"T",
                "last-used-ms":5,"colour":"red","machine":{"data":"yes","speed-target":"yes",
                "incline-target":"no","start-stop":"unknown","status-events":"no",
                "speed-min-centi-kmh":100,"speed-max-centi-kmh":1600,"speed-step-centi-kmh":10,
                "incline-min-deci-percent":0,"incline-max-deci-percent":0,
                "incline-step-deci-percent":0,"serial":"none"}}]}"#,
        )
        .expect("written");
        let Loaded::Read(loaded) = load(&path) else {
            panic!("unknown keys do not make the file corrupt");
        };
        let entry = loaded.get("x").expect("loaded");
        assert_eq!(entry.learned.machine.speed_max, 1600);
        save(&path, loaded.list()).expect("saved");
        let text = fs::read_to_string(&path).expect("read");
        for key in ["extra", "colour", "serial"] {
            assert!(!text.contains(key), "{key} in {text}");
        }
    }

    #[test]
    fn one_device_round_trips() {
        let path = temp_dir().join(FILE_NAME);
        let one = two().into_iter().take(1).collect::<Vec<_>>();
        save(&path, &one).expect("saved");
        assert!(matches!(load(&path), Loaded::Read(d) if d.list() == one));
    }

    #[test]
    fn findings_this_version_cannot_read_cost_neither_the_list_nor_the_others() {
        for (block, pause) in [
            (
                r#"{"machine":"m","start":"by-magic","pause":false,"spacing-ms":"soon",
                    "needs-running-belt":{"since":1},"despite-refusal-allowed":"yes","new":[1]}"#,
                Some(false),
            ),
            (r#"{"pause":false}"#, None),
            ("7", None),
            ("[]", None),
            ("null", None),
        ] {
            let text = format!(
                r#"{{"version":1,"devices":[{{"id":"x","kind":"treadmill","name":"T",
                    "last-used-ms":5,"control-test":{block}}}]}}"#
            );
            let loaded = from_text(&text)
                .expect("not corrupt")
                .expect("this version");
            let facts = loaded.get("x").expect("kept").learned.facts.clone();
            assert_eq!(facts.as_ref().and_then(|f| f.pause), pause, "{block}");
            if let Some(facts) = facts {
                assert_eq!((facts.start, facts.spacing_ms), (None, None));
                assert!(!facts.despite_refusal_allowed);
            }
        }
    }

    fn assert_corrupt(text: &[u8]) {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, text).expect("written");
        let loaded = load(&path);
        let Loaded::Corrupt {
            backup: Some(backup),
            ..
        } = loaded
        else {
            panic!("corrupt with backup expected for {text:?}, got {loaded:?}");
        };
        assert_eq!(fs::read(&backup).expect("backup"), text);
        assert!(backup.ends_with("devices.json.corrupt"));
        assert!(!path.exists());
    }

    #[test]
    fn an_empty_file_is_moved_aside() {
        assert_corrupt(b"");
    }

    #[test]
    fn a_truncated_file_is_moved_aside() {
        let text = to_text(&two()).expect("text");
        let cut = text.get(..text.len() / 2).expect("half");
        assert_corrupt(cut.as_bytes());
    }

    #[test]
    fn garbage_is_moved_aside() {
        assert_corrupt(b"{ not json");
        assert_corrupt(&[0xFF, 0xFE, 0x00]);
        assert_corrupt(
            br#"{"version":1,"devices":[{"id":"x","kind":"toaster","name":"","last-used-ms":0}]}"#,
        );
        assert_corrupt(br#"{"version":1,"devices":[{"id":"x","kind":"treadmill","name":"","last-used-ms":-1}]}"#);
        assert_corrupt(br#"{"version":1,"devices":{}}"#);
        assert_corrupt(
            br#"{"version":1,"devices":[{"id":"x","kind":"treadmill","name":"","last-used-ms":0,"body-sensor-location":256}]}"#,
        );
    }

    #[test]
    fn version_zero_and_a_missing_version_are_moved_aside() {
        assert_corrupt(br#"{"version":0,"devices":[]}"#);
        assert_corrupt(br#"{"devices":[]}"#);
    }

    #[test]
    fn a_newer_version_is_left_alone() {
        let path = temp_dir().join(FILE_NAME);
        let text = r#"{"version":2,"devices":[{"anything":"new"}]}"#;
        fs::write(&path, text).expect("written");
        assert!(matches!(load(&path), Loaded::Newer { version: 2 }));
        assert_eq!(fs::read_to_string(&path).expect("kept"), text);
    }

    #[test]
    fn a_hand_edited_list_is_cleaned_on_load() {
        let path = temp_dir().join(FILE_NAME);
        let mut list: Vec<SavedDevice> = (0..12_u64)
            .map(|n| SavedDevice {
                id: format!("d{n}"),
                kind: FoundKind::Treadmill,
                name: String::new(),
                last_used: UnixMillis(n),
                learned: Learned::default(),
            })
            .collect();
        list.push(SavedDevice {
            id: "d11".to_owned(),
            kind: FoundKind::Treadmill,
            name: "older copy".to_owned(),
            last_used: UnixMillis(0),
            learned: Learned::default(),
        });
        list.push(SavedDevice {
            id: String::new(),
            kind: FoundKind::Treadmill,
            name: String::new(),
            last_used: UnixMillis(99),
            learned: Learned::default(),
        });
        save(&path, &list).expect("saved");
        let Loaded::Read(loaded) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(loaded.list().len(), MAX_SAVED);
        assert_eq!(loaded.list().first().map(|d| d.id.as_str()), Some("d11"));
        assert_eq!(loaded.get("d11").map(|d| d.name.as_str()), Some(""));
        assert!(loaded.get("").is_none());
    }
}
