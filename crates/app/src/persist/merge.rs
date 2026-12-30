//! Two windows of the app on the same files: what is written when the file is no longer what
//! this window last read or wrote.
//!
//! Three states go in: `base` (what this window last read or wrote), `mine` (what it wants to
//! store) and `theirs` (what the file holds now). What only one side changed is taken from
//! that side. `base` stays what this window knows, never the merged result: what another
//! window added is then still an addition of the other's at the next write, not something this
//! one deleted.
//!
//! - Workouts: nothing is lost. Changed on both sides, or two new ones with the same id: both
//!   are kept, the other window's under a new id and with [`COPY`] behind its name. Deleted on
//!   one side and changed on the other: the changed one is kept.
//! - Devices: value by value, so what one window learned about a treadmill survives a connect
//!   in the other.
//! - Settings: key by key. A setting changed in both windows is the one changed last.

use std::collections::BTreeSet;

use fennecpace_core::session::UnixMillis;
use fennecpace_core::workout::model::{Workout, WorkoutId};
use serde_json::{Map, Value};

use super::workouts::same;
use crate::model::fields::{MAX_NAME_CHARS, cut};
use crate::model::saved::{Learned, SavedDevice, SavedDevices};
use crate::model::settings::Settings;

/// Behind the name of a workout that was changed in two windows: the other window's version.
pub const COPY: &str = " (other window)";

/// The workouts to write: `mine` in its order, then what only the other window has.
#[must_use]
pub fn workouts(base: &[Workout], mine: &[Workout], theirs: &[Workout]) -> Vec<Workout> {
    let find = |list: &[Workout], id: WorkoutId| list.iter().find(|w| w.id == id).cloned();
    let unchanged = |a: Option<&Workout>, b: Option<&Workout>| match (a, b) {
        (Some(a), Some(b)) => same(a, b),
        (None, None) => true,
        _ => false,
    };
    let mut ids: BTreeSet<u128> = [base, mine, theirs]
        .into_iter()
        .flatten()
        .map(|w| w.id.as_u128())
        .collect();
    let mut merged = Vec::with_capacity(mine.len());
    let mut copies = Vec::new();
    for own in mine {
        let before = find(base, own.id);
        let other = find(theirs, own.id);
        let mine_changed = !unchanged(Some(own), before.as_ref());
        let theirs_changed = !unchanged(other.as_ref(), before.as_ref());
        match other {
            Some(other) if theirs_changed && !mine_changed => merged.push(other),
            // Deleted in the other window and untouched here.
            None if theirs_changed && !mine_changed => {}
            Some(other) if theirs_changed && !same(own, &other) => {
                merged.push(own.clone());
                copies.push(other);
            }
            _ => merged.push(own.clone()),
        }
    }
    for other in theirs.iter().filter(|w| find(mine, w.id).is_none()) {
        let before = find(base, other.id);
        // Known here and gone from `mine`: deleted, unless the other window changed it.
        if before.is_none_or(|before| !same(&before, other)) {
            merged.push(other.clone());
        }
    }
    for mut copy in copies {
        // Above every id in use, as the workout list counts; around the end if there is none.
        let mut id = ids.last().map_or(0, |last| last.wrapping_add(1));
        while !ids.insert(id) {
            id = id.wrapping_add(1);
        }
        copy.id = WorkoutId::from_u128(id);
        let room = MAX_NAME_CHARS.saturating_sub(COPY.chars().count());
        // A copy of a copy needs no second mark.
        let name = copy.name.strip_suffix(COPY).unwrap_or(&copy.name);
        copy.name = format!("{}{COPY}", cut(name, room));
        merged.push(copy);
    }
    merged
}

/// `mine` if this window changed it, else what the file has.
fn pick<T: PartialEq + Clone>(base: &T, mine: &T, theirs: &T) -> T {
    if mine == base { theirs } else { mine }.clone()
}

fn device(base: Option<&SavedDevice>, mine: &SavedDevice, theirs: &SavedDevice) -> SavedDevice {
    let nothing = SavedDevice {
        id: mine.id.clone(),
        kind: mine.kind,
        name: String::new(),
        last_used: UnixMillis(0),
        learned: Learned::default(),
    };
    let base = base.unwrap_or(&nothing);
    let (b, m, t) = (&base.learned, &mine.learned, &theirs.learned);
    SavedDevice {
        id: mine.id.clone(),
        kind: mine.kind,
        name: pick(&base.name, &mine.name, &theirs.name),
        last_used: mine.last_used.max(theirs.last_used),
        learned: Learned {
            machine: pick(&b.machine, &m.machine, &t.machine),
            control: pick(&b.control, &m.control, &t.control),
            location: pick(&b.location, &m.location, &t.location),
            facts: pick(&b.facts, &m.facts, &t.facts),
            incline_offset: pick(&b.incline_offset, &m.incline_offset, &t.incline_offset),
        },
    }
}

/// The devices to write, in the order and within the bound of [`SavedDevices::from_list`].
#[must_use]
pub fn devices(base: &[SavedDevice], mine: &[SavedDevice], theirs: &[SavedDevice]) -> SavedDevices {
    fn find<'a>(list: &'a [SavedDevice], id: &str) -> Option<&'a SavedDevice> {
        list.iter().find(|d| d.id == id)
    }
    let mut merged: Vec<SavedDevice> = mine
        .iter()
        .filter_map(|own| {
            let before = find(base, &own.id);
            match find(theirs, &own.id) {
                Some(other) => Some(device(before, own, other)),
                // Forgotten in the other window, unless something is new here.
                None => (before != Some(own)).then(|| own.clone()),
            }
        })
        .collect();
    merged.extend(
        theirs
            .iter()
            .filter(|other| {
                find(mine, &other.id).is_none() && find(base, &other.id) != Some(*other)
            })
            .cloned(),
    );
    SavedDevices::from_list(merged)
}

/// The settings to write.
///
/// # Errors
///
/// Serialisation failed (it does not for this type).
pub fn settings(
    base: &Settings,
    mine: &Settings,
    theirs: &Settings,
) -> Result<Settings, serde_json::Error> {
    let merged = value(
        Some(&serde_json::to_value(base)?),
        Some(&serde_json::to_value(mine)?),
        Some(&serde_json::to_value(theirs)?),
    );
    serde_json::from_value::<Settings>(merged.unwrap_or(Value::Null)).map(Settings::sanitized)
}

/// Lists that are sets of keys: merged entry by entry, not as a whole.
const KEY_SETS: [&str; 2] = ["features", "features-off"];

fn value(base: Option<&Value>, mine: Option<&Value>, theirs: Option<&Value>) -> Option<Value> {
    if mine == base {
        return theirs.cloned();
    }
    let (Some(Value::Object(own)), Some(Value::Object(other))) = (mine, theirs) else {
        return mine.cloned();
    };
    let empty = Map::new();
    let before = base.and_then(Value::as_object).unwrap_or(&empty);
    let added = other.keys().filter(|key| !own.contains_key(*key));
    let mut merged = Map::new();
    for key in own.keys().chain(added) {
        let (b, m, t) = (before.get(key), own.get(key), other.get(key));
        let entry = if KEY_SETS.contains(&key.as_str()) {
            Some(key_set(b, m, t))
        } else {
            value(b, m, t)
        };
        if let Some(entry) = entry {
            merged.insert(key.clone(), entry);
        }
    }
    Some(Value::Object(merged))
}

fn key_set(base: Option<&Value>, mine: Option<&Value>, theirs: Option<&Value>) -> Value {
    let list = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
    let (base, mine, theirs) = (list(base), list(mine), list(theirs));
    let mut merged: Vec<Value> = theirs
        .into_iter()
        .filter(|key| mine.contains(key) || !base.contains(key))
        .collect();
    for key in mine {
        if !base.contains(&key) && !merged.contains(&key) {
            merged.push(key);
        }
    }
    Value::Array(merged)
}

#[cfg(test)]
mod tests;
