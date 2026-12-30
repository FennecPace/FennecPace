//! The Bluetooth devices the user has connected, remembered across starts so that getting back
//! to them is one tap. Pure state; the driver stores the list (`devices.json`, see
//! `crate::persist::devices`).
//!
//! - A device is remembered when its connect succeeded: a treadmill once its FTMS session is set
//!   up, a heart-rate sensor once its measurement is subscribed. A failed connect is not.
//! - Simulated devices are never remembered; only Bluetooth ids get here.
//! - One entry per id: connecting it again updates its name (when the device sent one) and
//!   when it was last used, and moves it to the front.
//! - At most [`MAX_SAVED`] entries, most recently used first. Remembering one more drops the
//!   one used longest ago.
//! - Remembering a device never connects anything: a saved device connects only when the user
//!   taps Connect.
//! - A saved device seen again is recognised by its id first. Ids are opaque strings from the
//!   platform, only compared. With no id match (a platform that hands out a new id), by kind
//!   and exact advertised name, but only when exactly one scanned device and exactly one saved
//!   entry fit; otherwise nothing is guessed. A device without a name is matched by id only.
//!   See `App::resolve`.
//! - Each entry keeps what the app learned while it was connected ([`Learned`]): for a
//!   treadmill what the machine reported and whether it granted control, for a sensor its body
//!   location. Fresh values replace stored ones whenever they differ. They are shown, marked as
//!   from the last connection, and nothing else: the belt controller never sees them. When a
//!   link comes up it gets the ranges the machine reports on that link, as always.
//! - What a control test found out about a treadmill ([`ControlFacts`]) is the one thing that is
//!   handed to the belt controller, as habits that raise no limit. It is dropped when the
//!   treadmill reports other features or ranges than it did then.

use fennecpace_core::session::UnixMillis;

use super::local_time::{self, UtcOffset};
use super::steering::ControlFacts;
use super::types::FoundKind;
use super::view::Capabilities;

/// How many devices are remembered, treadmills and sensors together.
pub const MAX_SAVED: usize = 8;

/// What the card of a saved device says when a connect could not find it.
pub const NOT_FOUND: &str =
    "Not found. It may be switched off, out of range, or connected to another device.";

/// What the card of a device says while the app looks for it before connecting.
pub const LOOKING: &str = "Looking for it…";

/// One remembered device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDevice {
    /// The platform's id, as a scan reports it and a connect needs it.
    pub id: String,
    /// Treadmill or heart-rate sensor.
    pub kind: FoundKind,
    /// The name it had when last connected; empty if it sent none.
    pub name: String,
    /// When it was last connected.
    pub last_used: UnixMillis,
    /// What the app learned about it while connected.
    pub learned: Learned,
}

/// What the app learned about a device while it was connected, kept for display (and for the
/// user's choice of cap) while it is not. Never the machine's range for a command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Learned {
    /// Treadmill: what the machine reported at its last connection, as the Devices page shows
    /// it. `known` false: nothing was read.
    pub machine: Capabilities,
    /// Treadmill: whether it granted control at its last connection. `None`: not settled.
    pub control: Option<bool>,
    /// Heart-rate sensor: the Body Sensor Location it reported, raw. `None`: not read.
    pub location: Option<u8>,
    /// Treadmill: what a control test found out, for the belt controller.
    pub facts: Option<ControlFacts>,
    /// Treadmill: its real incline where the console shows 0 %, 0.1 %. Set by the user, not
    /// learned: no treadmill reports it (`crate::model::deck`).
    pub incline_offset: i16,
}

/// The remembered devices, most recently used first. See the [module documentation](self).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedDevices {
    list: Vec<SavedDevice>,
}

impl SavedDevices {
    /// The list as loaded: entries without an id are dropped, then it is sorted by last use
    /// (most recent first), a repeated id keeps its most recent entry, and only the first
    /// [`MAX_SAVED`] stay.
    #[must_use]
    pub fn from_list(mut list: Vec<SavedDevice>) -> Self {
        list.retain(|d| !d.id.is_empty());
        list.sort_by_key(|d| std::cmp::Reverse(d.last_used));
        let mut kept: Vec<SavedDevice> = Vec::with_capacity(list.len().min(MAX_SAVED));
        for device in list {
            if kept.len() == MAX_SAVED {
                break;
            }
            if !kept.iter().any(|d| d.id == device.id) {
                kept.push(device);
            }
        }
        Self { list: kept }
    }

    /// The entries, most recently used first.
    #[must_use]
    pub fn list(&self) -> &[SavedDevice] {
        &self.list
    }

    /// The entry with this id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&SavedDevice> {
        self.list.iter().find(|d| d.id == id)
    }

    /// The device `id` was connected at `now`. `name` is the name it has now; `None` or empty
    /// keeps the stored one. Returns whether the list changed.
    pub fn remember(
        &mut self,
        id: &str,
        kind: FoundKind,
        name: Option<&str>,
        now: UnixMillis,
    ) -> bool {
        if id.is_empty() {
            return false;
        }
        let position = self.list.iter().position(|d| d.id == id);
        let old = position.map(|i| self.list.remove(i));
        let name = name
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .or_else(|| old.as_ref().map(|d| d.name.clone()))
            .unwrap_or_default();
        let entry = SavedDevice {
            id: id.to_owned(),
            kind,
            name,
            last_used: now,
            learned: old.as_ref().map(|d| d.learned.clone()).unwrap_or_default(),
        };
        let changed = old.as_ref() != Some(&entry) || position != Some(0);
        self.list.insert(0, entry);
        self.list.truncate(MAX_SAVED);
        changed
    }

    /// Replaces what is stored about the saved treadmill `id` with what its machine reports now
    /// and whether it granted control (`None` keeps the stored answer). Returns whether
    /// anything changed; an id that is not saved changes nothing.
    pub fn learn_machine(
        &mut self,
        id: &str,
        machine: &Capabilities,
        control: Option<bool>,
    ) -> bool {
        let Some(entry) = self.list.iter_mut().find(|d| d.id == id) else {
            return false;
        };
        let mut changed = false;
        if machine.known && entry.learned.machine != *machine {
            entry.learned.machine = machine.clone();
            changed = true;
        }
        if control.is_some() && entry.learned.control != control {
            entry.learned.control = control;
            changed = true;
        }
        changed
    }

    /// Stores the Body Sensor Location the saved sensor `id` reported. Returns whether it
    /// changed; an id that is not saved changes nothing.
    pub fn learn_location(&mut self, id: &str, location: u8) -> bool {
        let Some(entry) = self.list.iter_mut().find(|d| d.id == id) else {
            return false;
        };
        let changed = entry.learned.location != Some(location);
        entry.learned.location = Some(location);
        changed
    }

    /// Replaces what a control test found out about the saved treadmill `id`. Returns whether
    /// anything changed; an id that is not saved changes nothing.
    pub fn learn_facts(&mut self, id: &str, facts: Option<ControlFacts>) -> bool {
        let Some(entry) = self.list.iter_mut().find(|d| d.id == id) else {
            return false;
        };
        let changed = entry.learned.facts != facts;
        entry.learned.facts = facts;
        changed
    }

    /// Stores the real incline of the saved treadmill `id` at 0 %. Returns whether it changed;
    /// an id that is not saved changes nothing.
    pub fn set_incline_offset(&mut self, id: &str, offset: i16) -> bool {
        let Some(entry) = self.list.iter_mut().find(|d| d.id == id) else {
            return false;
        };
        let changed = entry.learned.incline_offset != offset;
        entry.learned.incline_offset = offset;
        changed
    }

    /// The saved treadmill used last that has machine facts, with them.
    #[must_use]
    pub fn last_machine(&self) -> Option<&SavedDevice> {
        self.list
            .iter()
            .find(|d| d.kind == FoundKind::Treadmill && d.learned.machine.known)
    }

    /// The saved device `old` now has the id `new` (its id changed). Nothing else changes.
    /// Returns whether `old` was saved; `new` must not be saved already.
    pub fn replace_id(&mut self, old: &str, new: &str) -> bool {
        if new.is_empty() || self.get(new).is_some() {
            return false;
        }
        match self.list.iter_mut().find(|d| d.id == old) {
            Some(entry) => {
                new.clone_into(&mut entry.id);
                true
            }
            None => false,
        }
    }

    /// Forgets the device `id`. Returns whether it was saved.
    pub fn forget(&mut self, id: &str) -> bool {
        let before = self.list.len();
        self.list.retain(|d| d.id != id);
        self.list.len() != before
    }
}

/// One sentence on what a saved treadmill reported at its last connection, for the panel that
/// shows those facts: "Home treadmill, from its last connection: control was granted. Not
/// live: ...".
#[must_use]
pub fn last_machine_note(device: &SavedDevice) -> String {
    let name = if device.name.is_empty() {
        "Treadmill"
    } else {
        device.name.as_str()
    };
    let control = match device.learned.control {
        Some(true) => ": control was granted",
        Some(false) => ": control was refused",
        None => "",
    };
    format!(
        "{name}, from its last connection{control}. Not live: FennecPace reads the machine again \
         when it connects."
    )
}

/// "last used today", "last used yesterday" or "last used Wed 9 Dec", in local time with the
/// offset in force now (`None`: UTC, the date marked as such).
#[must_use]
pub fn last_used(at: UnixMillis, now: UnixMillis, offset: Option<UtcOffset>) -> String {
    let (day, today) = (
        local_time::day_number(at, offset),
        local_time::day_number(now, offset),
    );
    if day == today {
        "last used today".to_owned()
    } else if day.saturating_add(1) == today {
        "last used yesterday".to_owned()
    } else {
        format!("last used {}", local_time::date(at, offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400_000;

    fn saved(id: &str, at: u64) -> SavedDevice {
        SavedDevice {
            id: id.to_owned(),
            kind: FoundKind::Treadmill,
            name: format!("Device {id}"),
            last_used: UnixMillis(at),
            learned: Learned::default(),
        }
    }

    fn ids(saved: &SavedDevices) -> Vec<&str> {
        saved.list().iter().map(|d| d.id.as_str()).collect()
    }

    #[test]
    fn the_same_device_connected_twice_is_one_entry_updated() {
        let mut list = SavedDevices::default();
        assert!(list.remember("a", FoundKind::Treadmill, Some("Belt"), UnixMillis(1)));
        assert!(list.remember("b", FoundKind::HeartRateSensor, None, UnixMillis(2)));
        assert!(list.remember("a", FoundKind::Treadmill, Some("Belt"), UnixMillis(3)));
        assert_eq!(ids(&list), ["a", "b"]);
        assert_eq!(list.get("a").map(|d| d.last_used), Some(UnixMillis(3)));
    }

    #[test]
    fn a_renamed_device_updates_its_name_and_no_name_keeps_it() {
        let mut list = SavedDevices::default();
        list.remember("a", FoundKind::Treadmill, Some("Old"), UnixMillis(1));
        list.remember("a", FoundKind::Treadmill, Some("New"), UnixMillis(2));
        assert_eq!(list.get("a").map(|d| d.name.as_str()), Some("New"));
        list.remember("a", FoundKind::Treadmill, None, UnixMillis(3));
        list.remember("a", FoundKind::Treadmill, Some(""), UnixMillis(4));
        assert_eq!(list.get("a").map(|d| d.name.as_str()), Some("New"));
    }

    #[test]
    fn the_same_entry_again_is_no_change() {
        let mut list = SavedDevices::default();
        list.remember("a", FoundKind::Treadmill, Some("Belt"), UnixMillis(1));
        assert!(!list.remember("a", FoundKind::Treadmill, Some("Belt"), UnixMillis(1)));
    }

    #[test]
    fn one_past_the_bound_drops_the_one_used_longest_ago() {
        let mut list = SavedDevices::default();
        for n in 0..MAX_SAVED {
            list.remember(
                &format!("d{n}"),
                FoundKind::Treadmill,
                None,
                UnixMillis(u64::try_from(n).unwrap_or(0)),
            );
        }
        assert_eq!(list.list().len(), MAX_SAVED);
        assert!(list.get("d0").is_some());
        list.remember("new", FoundKind::HeartRateSensor, None, UnixMillis(100));
        assert_eq!(list.list().len(), MAX_SAVED);
        assert!(list.get("d0").is_none(), "the oldest went");
        assert!(list.get("d1").is_some());
        assert_eq!(ids(&list).first(), Some(&"new"));
        // Using a saved one again at the bound drops nothing.
        list.remember("d1", FoundKind::Treadmill, None, UnixMillis(101));
        assert_eq!(list.list().len(), MAX_SAVED);
        assert!(list.get("d2").is_some());
    }

    #[test]
    fn an_empty_id_is_never_remembered() {
        let mut list = SavedDevices::default();
        assert!(!list.remember("", FoundKind::Treadmill, Some("x"), UnixMillis(1)));
        assert!(list.list().is_empty());
    }

    #[test]
    fn forgetting_removes_only_that_entry() {
        let mut list = SavedDevices::from_list(vec![saved("a", 2), saved("b", 1)]);
        assert!(list.forget("a"));
        assert!(!list.forget("a"), "already gone");
        assert!(!list.forget("zzz"));
        assert_eq!(ids(&list), ["b"]);
        assert!(list.forget("b"));
        assert!(list.list().is_empty());
        assert!(!list.forget("b"), "forgetting from an empty list");
    }

    #[test]
    fn a_loaded_list_is_sorted_deduplicated_and_bounded() {
        let mut raw: Vec<SavedDevice> = (0..10).map(|n| saved(&format!("d{n}"), n)).collect();
        raw.push(saved("d9", 50));
        raw.push(saved("", 99));
        let list = SavedDevices::from_list(raw);
        assert_eq!(list.list().len(), MAX_SAVED);
        assert_eq!(ids(&list)[..3], ["d9", "d8", "d7"]);
        assert_eq!(list.get("d9").map(|d| d.last_used), Some(UnixMillis(50)));
        assert!(list.get("").is_none());
        assert!(list.get("d0").is_none() && list.get("d1").is_none());
        assert!(SavedDevices::from_list(Vec::new()).list().is_empty());
    }

    fn machine(speed_max: i32) -> Capabilities {
        Capabilities {
            known: true,
            speed_min: 100,
            speed_max,
            speed_step: 10,
            incline_max: 150,
            incline_step: 5,
            ..Capabilities::default()
        }
    }

    #[test]
    fn learned_facts_are_kept_across_connects_and_replaced_by_fresh_ones() {
        let mut list = SavedDevices::default();
        list.remember("a", FoundKind::Treadmill, Some("Belt"), UnixMillis(1));
        assert!(list.learn_machine("a", &machine(2000), Some(true)));
        assert!(
            !list.learn_machine("a", &machine(2000), Some(true)),
            "same again"
        );
        assert!(
            !list.learn_machine("a", &machine(2000), None),
            "control kept"
        );
        // Connected again: the facts stay until the machine reports new ones.
        list.remember("a", FoundKind::Treadmill, Some("Belt"), UnixMillis(2));
        assert_eq!(
            list.get("a").map(|d| d.learned.machine.speed_max),
            Some(2000)
        );
        assert!(list.learn_machine("a", &machine(1600), Some(false)));
        let learned = &list.get("a").map(|d| d.learned.clone()).unwrap_or_default();
        assert_eq!(learned.machine.speed_max, 1600);
        assert_eq!(learned.control, Some(false));
        // Nothing read yet is no fact: it does not wipe the stored ones.
        assert!(!list.learn_machine("a", &Capabilities::default(), None));
        assert_eq!(
            list.last_machine().map(|d| d.learned.machine.speed_max),
            Some(1600)
        );
        // An id that is not saved learns nothing.
        assert!(!list.learn_machine("b", &machine(2400), Some(true)));
        assert!(!list.learn_location("b", 1));
    }

    #[test]
    fn a_sensor_keeps_its_location() {
        let mut list = SavedDevices::default();
        list.remember(
            "hr",
            FoundKind::HeartRateSensor,
            Some("Strap"),
            UnixMillis(1),
        );
        assert!(list.learn_location("hr", 1));
        assert!(!list.learn_location("hr", 1));
        list.remember("hr", FoundKind::HeartRateSensor, None, UnixMillis(2));
        assert_eq!(list.get("hr").and_then(|d| d.learned.location), Some(1));
        assert!(list.last_machine().is_none(), "a sensor is no machine");
    }

    #[test]
    fn the_last_machine_note_names_the_machine_and_its_control_answer() {
        let mut device = saved("a", 1);
        device.name = "Home treadmill".to_owned();
        device.learned.control = Some(true);
        assert!(
            last_machine_note(&device)
                .starts_with("Home treadmill, from its last connection: control was granted. ")
        );
        device.learned.control = Some(false);
        assert!(last_machine_note(&device).contains(": control was refused."));
        device.learned.control = None;
        device.name.clear();
        assert!(
            last_machine_note(&device).starts_with("Treadmill, from its last connection. Not live")
        );
    }

    #[test]
    fn last_used_words() {
        let utc = Some(UtcOffset::UTC);
        let now = UnixMillis(1_796_774_400_000 + 3_600_000);
        assert_eq!(last_used(now, now, utc), "last used today");
        assert_eq!(
            last_used(UnixMillis(now.0 - DAY), now, utc),
            "last used yesterday"
        );
        assert_eq!(
            last_used(UnixMillis(now.0 - 2 * DAY), now, utc),
            "last used Mon 7 Dec"
        );
        // A time after now (a clock set back) is a date, never a panic.
        assert_eq!(
            last_used(UnixMillis(now.0 + 2 * DAY), now, utc),
            "last used Fri 11 Dec"
        );
        assert!(!last_used(UnixMillis(u64::MAX), UnixMillis(0), utc).is_empty());
        // Unknown offset: UTC, marked.
        assert_eq!(
            last_used(UnixMillis(now.0 - 2 * DAY), now, None),
            "last used Mon 7 Dec (UTC)"
        );
    }

    #[test]
    fn last_used_counts_local_days() {
        // 2026-12-09 23:30 UTC and 2026-12-10 00:30 UTC: two UTC days, one day in UTC-02:00.
        let used = UnixMillis(1_796_774_400_000 + 23 * 3_600_000 + 1_800_000);
        let now = UnixMillis(used.0 + 3_600_000);
        let west = UtcOffset::from_seconds(-2 * 3600);
        assert_eq!(last_used(used, now, west), "last used today");
        assert_eq!(
            last_used(used, now, Some(UtcOffset::UTC)),
            "last used yesterday"
        );
    }
}
