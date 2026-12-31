//! The user's pace zones (feature `pace-zones`, Settings tab "Pace"): the eight built-in zones
//! and up to [`MAX_CUSTOM_ZONES`] of the user's own, plus the optional threshold values.
//!
//! - **Order.** The built-in zones first, from recovery to sprint
//!   ([`ZoneKey::ALL`]), then the user's own in the order they were made.
//! - **Ranges.** A zone has a slow end and a fast end. Zones may overlap and may leave gaps,
//!   as people's zones do: the only rules are that the slow end is not faster than the fast
//!   end and that both lie between 1:30 and 30:00 per kilometre
//!   ([`fennecpace_core::workout::zones::PACE_BOUNDS`]). An end that is moved stops at the
//!   other end and at the bounds; it never pushes the other end.
//! - **Names.** At most [`MAX_ZONE_NAME_CHARS`] characters; a longer name is cut. A built-in
//!   zone renamed to nothing gets its own name back; a zone of the user's keeps the name it
//!   had.
//! - **Built-in zones** cannot be deleted, because templates refer to them by key; they can be
//!   reset to the default table. **Own zones** can be deleted. Their ids are never used twice,
//!   so a workout that asked for a deleted zone is never taken over by a newer one.
//! - **Defaults are slow** ([`fennecpace_core::workout::zones::default_range`]): nobody is
//!   assumed to be fast.
//! - **Threshold pace and threshold heart rate** are typed in by the user (from a watch or a
//!   field test); the app does not measure them. With a threshold pace the eight built-in
//!   zones can be suggested ([`PaceZones::suggestion`]); they are applied only when the user
//!   confirms, and the user's own zones are left alone.
//!
//! A zone is what a workout step may ask for instead of a fixed speed; the step then runs at
//! the middle of the zone ([`PaceZones::speed_of`]). Nothing here reaches the belt: a zone
//! only ever becomes a desired speed, clamped like any other. The threshold heart rate is
//! used for the heart-rate zones' suggestion alone and never for the belt.

use fennecpace_core::units::{Pace, Speed, div_km_per_mile, times_km_per_mile};
use fennecpace_core::workout::model::{Step, Target};
use fennecpace_core::workout::zones::{
    PACE_BOUNDS, PaceRange, THRESHOLD_BOUNDS, ThresholdOutOfRange, ZoneId, ZoneKey, ZoneRef,
    default_range, suggest,
};
use serde::{Deserialize, Serialize};

use super::fields;
use super::types::Units;
use super::view::{self, int};

/// Most zones of the user's own, beside the eight built-in ones.
pub const MAX_CUSTOM_ZONES: usize = 8;

/// Most characters of a zone's name.
pub const MAX_ZONE_NAME_CHARS: usize = 24;

/// One press of a pace stepper, in seconds of the unit shown (per kilometre or per mile).
pub const PACE_STEP_S: i32 = 5;

/// The pace `steps` presses of a stepper away from `from`, in seconds per kilometre and not
/// bounded yet; plus is slower.
///
/// Paces are kept in whole seconds per kilometre, which are 1.6 s per mile: a pace per mile can
/// be shown up to a second beside the one meant. One that near to a multiple of the step
/// counts as that multiple, so that presses do not drift off it.
#[must_use]
pub fn stepped(from: Pace, steps: i32, units: Units) -> i64 {
    let step = i64::from(PACE_STEP_S);
    let per_km = i64::from(from.secs_per_km());
    let delta = i64::from(steps).saturating_mul(step);
    match units {
        Units::Metric => per_km.saturating_add(delta),
        Units::Imperial => {
            let to_mile = times_km_per_mile(u64::from(from.secs_per_km()));
            let shown = to_mile
                .and_then(|secs| i64::try_from(secs).ok())
                .unwrap_or(per_km);
            let grid = shown.saturating_add(step / 2) / step * step;
            let shown = if (grid - shown).abs() <= 1 {
                grid
            } else {
                shown
            };
            let wanted = u64::try_from(shown.saturating_add(delta)).unwrap_or(0);
            div_km_per_mile(wanted)
                .and_then(|secs| i64::try_from(secs).ok())
                .unwrap_or(i64::MAX)
        }
    }
}

/// Lowest and highest threshold heart rate the settings accept, bpm.
pub const THRESHOLD_HR_RANGE: (u16, u16) = (80, 220);

/// The threshold pace the stepper starts from when none is set: 7:00 /km. Slow on purpose, as
/// the default zones are.
const THRESHOLD_PACE_START: u16 = 420;

/// The threshold heart rate the stepper starts from when none is set, bpm.
const THRESHOLD_HR_START: u16 = 160;

/// What is said when a typed threshold pace lies outside the accepted range.
#[must_use]
pub fn threshold_pace_refused(units: Units) -> String {
    format!(
        "A threshold pace lies {}. Nothing was changed.",
        between(THRESHOLD_BOUNDS, units)
    )
}

/// "between 2:30 and 15:00 per kilometre": the fastest and the slowest pace of a range, in the
/// units the user types a pace in.
#[must_use]
pub fn between((fastest, slowest): (u16, u16), units: Units) -> String {
    let text = |secs| fields::pace_text(Pace::from_secs_per_km(secs), units);
    let unit = match units {
        Units::Metric => "kilometre",
        Units::Imperial => "mile",
    };
    format!("between {} and {} per {unit}", text(fastest), text(slowest))
}

/// Gives every step that asks for a zone the speed `speed_of` has for it. A zone it does not
/// know leaves the step at the speed it has.
pub fn set_zone_speeds<'a>(
    steps: impl IntoIterator<Item = &'a mut Step>,
    speed_of: impl Fn(ZoneRef) -> Option<Speed>,
) {
    for step in steps {
        if let Target::Zone { zone, speed } = &mut step.target
            && let Some(current) = speed_of(*zone)
        {
            *speed = current;
        }
    }
}

/// Gives every step without a target the walking speed.
pub fn set_walking_speed<'a>(steps: impl IntoIterator<Item = &'a mut Step>, walking: Speed) {
    for step in steps {
        if let Target::NoTarget { speed } = &mut step.target {
            *speed = walking;
        }
    }
}

/// One zone: its name and its range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    /// The name shown; never empty.
    pub name: String,
    /// From the slow end to the fast end.
    pub range: PaceRange,
}

/// The user's zones and threshold values. See the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Stored", into = "Stored")]
pub struct PaceZones {
    builtin: [Zone; 8],
    custom: Vec<(ZoneId, Zone)>,
    /// The next id of the versions that counted them up (to 0.4.4): kept for those, unused here.
    next_id: u128,
    threshold_pace: Option<Pace>,
    threshold_hr: Option<u16>,
}

impl Default for PaceZones {
    fn default() -> Self {
        Self {
            builtin: ZoneKey::ALL.map(default_zone),
            custom: Vec::new(),
            next_id: 1,
            threshold_pace: None,
            threshold_hr: None,
        }
    }
}

fn default_zone(key: ZoneKey) -> Zone {
    Zone {
        name: key.name().to_owned(),
        range: default_range(key),
    }
}

/// The settings file's form: every zone with its key or its id.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Stored {
    zones: Vec<StoredZone>,
    /// 32 hex digits, as the ids.
    next_id: String,
    /// Seconds per kilometre.
    threshold_pace: Option<u16>,
    /// Beats per minute.
    threshold_hr: Option<u16>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct StoredZone {
    /// A built-in zone's key.
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    /// An own zone's id, 32 hex digits.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    /// Seconds per kilometre.
    slow: u16,
    /// Seconds per kilometre.
    fast: u16,
}

impl From<PaceZones> for Stored {
    fn from(zones: PaceZones) -> Self {
        let stored = |zone: &Zone| StoredZone {
            key: None,
            id: None,
            name: zone.name.clone(),
            slow: zone.range.slow().secs_per_km(),
            fast: zone.range.fast().secs_per_km(),
        };
        let builtin = ZoneKey::ALL
            .iter()
            .zip(&zones.builtin)
            .map(|(key, zone)| StoredZone {
                key: Some(key.key().to_owned()),
                ..stored(zone)
            });
        let custom = zones.custom.iter().map(|(id, zone)| StoredZone {
            id: Some(format!("{:032x}", id.as_u128())),
            ..stored(zone)
        });
        Self {
            zones: builtin.chain(custom).collect(),
            next_id: format!("{:032x}", zones.next_id),
            threshold_pace: zones.threshold_pace.map(Pace::secs_per_km),
            threshold_hr: zones.threshold_hr,
        }
    }
}

impl From<Stored> for PaceZones {
    /// Reads what is usable and leaves the rest at its default, so that a damaged or
    /// hand-edited entry costs that entry only: an unknown key is skipped, a range outside the
    /// rules keeps the zone's default (an own zone with such a range is dropped), a name is
    /// cut to its limit, own zones past the limit or with an id seen before are dropped, and a
    /// threshold value outside its range is forgotten.
    fn from(stored: Stored) -> Self {
        let mut zones = Self::default();
        let hex = |text: &str| {
            (text.len() == 32)
                .then(|| u128::from_str_radix(text, 16).ok())
                .flatten()
        };
        for entry in stored.zones {
            let range = PaceRange::new(entry.slow, entry.fast).ok();
            if let Some(key) = entry.key.as_deref().and_then(ZoneKey::from_key) {
                let zone = &mut zones.builtin[key.index()];
                zone.name = clean_name(&entry.name).unwrap_or_else(|| key.name().to_owned());
                if let Some(range) = range {
                    zone.range = range;
                }
            } else if let (Some(id), Some(range), None) =
                (entry.id.as_deref().and_then(hex), range, &entry.key)
            {
                let id = ZoneId::from_u128(id);
                let known = zones.custom.iter().any(|(other, _)| *other == id);
                if id.as_u128() != 0 && !known && zones.custom.len() < MAX_CUSTOM_ZONES {
                    let name = clean_name(&entry.name).unwrap_or_else(|| "Zone".to_owned());
                    zones.custom.push((id, Zone { name, range }));
                }
            }
        }
        let highest = zones
            .custom
            .iter()
            .map(|(id, _)| id.as_u128())
            .max()
            .unwrap_or(0);
        zones.next_id = hex(&stored.next_id)
            .unwrap_or(1)
            .max(highest.saturating_add(1))
            .max(1);
        zones.threshold_pace = stored
            .threshold_pace
            .filter(|secs| (THRESHOLD_BOUNDS.0..=THRESHOLD_BOUNDS.1).contains(secs))
            .map(Pace::from_secs_per_km);
        zones.threshold_hr = stored
            .threshold_hr
            .filter(|bpm| (THRESHOLD_HR_RANGE.0..=THRESHOLD_HR_RANGE.1).contains(bpm));
        zones
    }
}

/// One zone as the phone transfer's codes carry it ([`crate::transfer::codec`]): a built-in
/// zone by its key or an own zone by its id, its name (`None`: a built-in zone's own name) and
/// its range in seconds per kilometre, slow end first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireZone {
    /// The built-in zone, or `None` for an own zone with `id`.
    pub key: Option<ZoneKey>,
    /// An own zone's id.
    pub id: u128,
    /// The name; `None` for a built-in zone that keeps its own.
    pub name: Option<String>,
    /// Slow end, seconds per kilometre.
    pub slow: u16,
    /// Fast end, seconds per kilometre.
    pub fast: u16,
}

impl PaceZones {
    /// The zones in list order as the codes carry them, the id the next own zone gets.
    #[must_use]
    pub fn to_wire(&self) -> (Vec<WireZone>, u128) {
        let zones = self
            .iter()
            .map(|(zone_ref, zone)| {
                let (key, id) = match zone_ref {
                    ZoneRef::Builtin(key) => (Some(key), 0),
                    ZoneRef::Custom(id) => (None, id.as_u128()),
                };
                WireZone {
                    key,
                    id,
                    name: (key.map(ZoneKey::name) != Some(zone.name.as_str()))
                        .then(|| zone.name.clone()),
                    slow: zone.range.slow().secs_per_km(),
                    fast: zone.range.fast().secs_per_km(),
                }
            })
            .collect();
        (zones, self.next_id)
    }

    /// Zones from what the codes carried, read by the same lenient rules as the settings file
    /// (see `From<Stored>`): whatever does not pass them keeps its default or is dropped.
    #[must_use]
    pub fn from_wire(
        zones: Vec<WireZone>,
        next_id: u128,
        threshold_pace: Option<u16>,
        threshold_hr: Option<u16>,
    ) -> Self {
        Self::from(Stored {
            zones: zones
                .into_iter()
                .map(|zone| StoredZone {
                    key: zone.key.map(|key| key.key().to_owned()),
                    id: zone.key.is_none().then(|| format!("{:032x}", zone.id)),
                    name: match (zone.name, zone.key) {
                        (Some(name), _) => name,
                        (None, Some(key)) => key.name().to_owned(),
                        (None, None) => String::new(),
                    },
                    slow: zone.slow,
                    fast: zone.fast,
                })
                .collect(),
            next_id: format!("{next_id:032x}"),
            threshold_pace,
            threshold_hr,
        })
    }
}

/// A name as it is kept: trimmed and cut to [`MAX_ZONE_NAME_CHARS`]; `None` when nothing is
/// left.
fn clean_name(name: &str) -> Option<String> {
    let name = fields::cut(name.trim(), MAX_ZONE_NAME_CHARS);
    let name = name.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}

impl PaceZones {
    /// Number of zones: the eight built-in ones and the user's own.
    #[must_use]
    pub fn len(&self) -> usize {
        self.builtin.len() + self.custom.len()
    }

    /// Never: the built-in zones are always there.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The zone at `index` of the list (built-in first) with its reference.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<(ZoneRef, &Zone)> {
        if let Some(zone) = self.builtin.get(index) {
            return Some((ZoneRef::Builtin(ZoneKey::ALL[index]), zone));
        }
        let (id, zone) = self.custom.get(index.checked_sub(self.builtin.len())?)?;
        Some((ZoneRef::Custom(*id), zone))
    }

    /// Every zone in list order.
    pub fn iter(&self) -> impl Iterator<Item = (ZoneRef, &Zone)> {
        (0..self.len()).filter_map(|i| self.get(i))
    }

    /// The position of `zone` in the list; `None` for an own zone that no longer exists.
    #[must_use]
    pub fn index_of(&self, zone: ZoneRef) -> Option<usize> {
        self.iter().position(|(other, _)| other == zone)
    }

    /// The zone `zone` refers to; `None` for an own zone that no longer exists.
    #[must_use]
    pub fn zone(&self, zone: ZoneRef) -> Option<&Zone> {
        self.index_of(zone)
            .and_then(|i| self.get(i))
            .map(|(_, z)| z)
    }

    /// The speed a step asking for `zone` runs at: the middle of the zone's range, in
    /// 0.01 km/h (the machine's speed step is applied when the target is resolved). `None`
    /// for an own zone that no longer exists: the step then keeps the speed it has.
    #[must_use]
    pub fn speed_of(&self, zone: ZoneRef) -> Option<Speed> {
        self.zone(zone).map(|z| z.range.mid_speed())
    }

    fn zone_mut(&mut self, index: usize) -> Option<&mut Zone> {
        let builtin = self.builtin.len();
        if index < builtin {
            self.builtin.get_mut(index)
        } else {
            self.custom.get_mut(index - builtin).map(|(_, zone)| zone)
        }
    }

    /// Renames the zone at `index`. See the module documentation for the rules.
    pub fn rename(&mut self, index: usize, name: &str) {
        let fallback = ZoneKey::ALL.get(index).map(|key| key.name().to_owned());
        let Some(zone) = self.zone_mut(index) else {
            return;
        };
        if let Some(name) = clean_name(name).or(fallback) {
            zone.name = name;
        }
    }

    /// Moves the slow end of the zone at `index` to `secs` per kilometre, stopped at the
    /// slowest and the fastest pace allowed. Moved past the fast end, it takes the fast end
    /// along: a zone is carried to another range from either end, in any order.
    pub fn set_slow(&mut self, index: usize, secs: i64) {
        let Some(zone) = self.zone_mut(index) else {
            return;
        };
        let slow = clamp_u16(secs, PACE_BOUNDS.0, PACE_BOUNDS.1);
        let fast = zone.range.fast().secs_per_km().min(slow);
        zone.range = PaceRange::new(slow, fast).unwrap_or(zone.range);
    }

    /// Moves the fast end of the zone at `index` to `secs` per kilometre, stopped at the
    /// slowest and the fastest pace allowed. Moved past the slow end, it takes the slow end
    /// along.
    pub fn set_fast(&mut self, index: usize, secs: i64) {
        let Some(zone) = self.zone_mut(index) else {
            return;
        };
        let fast = clamp_u16(secs, PACE_BOUNDS.0, PACE_BOUNDS.1);
        let slow = zone.range.slow().secs_per_km().max(fast);
        zone.range = PaceRange::new(slow, fast).unwrap_or(zone.range);
    }

    /// Moves the slow end by `steps` presses of its stepper ([`stepped`]).
    pub fn change_slow(&mut self, index: usize, steps: i32, units: Units) {
        if let Some((_, zone)) = self.get(index) {
            let secs = stepped(zone.range.slow(), steps, units);
            self.set_slow(index, secs);
        }
    }

    /// Moves the fast end by `steps` presses of its stepper ([`stepped`]).
    pub fn change_fast(&mut self, index: usize, steps: i32, units: Units) {
        if let Some((_, zone)) = self.get(index) {
            let secs = stepped(zone.range.fast(), steps, units);
            self.set_fast(index, secs);
        }
    }

    /// Whether the zone at `index` is a built-in one that differs from the default table.
    #[must_use]
    pub fn can_reset(&self, index: usize) -> bool {
        ZoneKey::ALL
            .get(index)
            .is_some_and(|key| self.builtin[index] != default_zone(*key))
    }

    /// Puts the built-in zone at `index` back to its default name and range. An own zone is
    /// left as it is.
    pub fn reset(&mut self, index: usize) {
        if let Some(key) = ZoneKey::ALL.get(index) {
            self.builtin[index] = default_zone(*key);
        }
    }

    /// Whether one more zone can be added.
    #[must_use]
    pub fn can_add(&self) -> bool {
        self.custom.len() < MAX_CUSTOM_ZONES
    }

    /// Adds a zone of the user's own with the easy zone's range, to be renamed and changed,
    /// and returns its index. `None` at the limit.
    pub fn add(&mut self) -> Option<usize> {
        if !self.can_add() {
            return None;
        }
        let id = ZoneId::from_u128(crate::ids::guid());
        // Above every id in use, as a load sets it.
        self.next_id = self.next_id.max(id.as_u128().saturating_add(1));
        let name = format!("My zone {}", self.custom.len() + 1);
        let range = self.builtin[ZoneKey::Easy.index()].range;
        self.custom.push((id, Zone { name, range }));
        Some(self.len() - 1)
    }

    /// Deletes the own zone at `index` and returns its reference. A built-in zone is not
    /// deleted.
    pub fn delete(&mut self, index: usize) -> Option<ZoneRef> {
        let at = index.checked_sub(self.builtin.len())?;
        (at < self.custom.len()).then(|| ZoneRef::Custom(self.custom.remove(at).0))
    }

    /// The threshold pace, if the user entered one.
    #[must_use]
    pub const fn threshold_pace(&self) -> Option<Pace> {
        self.threshold_pace
    }

    /// The threshold heart rate in bpm, if the user entered one.
    #[must_use]
    pub const fn threshold_hr(&self) -> Option<u16> {
        self.threshold_hr
    }

    /// Sets or clears the threshold pace.
    ///
    /// # Errors
    ///
    /// A pace outside the accepted range ([`threshold_pace_refused`] says so); nothing changes.
    pub fn set_threshold_pace(&mut self, pace: Option<Pace>) -> Result<(), ThresholdOutOfRange> {
        if let Some(pace) = pace {
            let _zones = suggest(pace)?;
        }
        self.threshold_pace = pace;
        Ok(())
    }

    /// Presses of the threshold pace stepper: [`stepped`] from the pace set, stopped at the
    /// ends of the accepted range. With none set, the first press sets 7:00 /km.
    pub fn change_threshold_pace(&mut self, steps: i32, units: Units) {
        let secs = match self.threshold_pace {
            Some(pace) => clamp_u16(
                stepped(pace, steps, units),
                THRESHOLD_BOUNDS.0,
                THRESHOLD_BOUNDS.1,
            ),
            None => THRESHOLD_PACE_START,
        };
        self.threshold_pace = Some(Pace::from_secs_per_km(secs));
    }

    /// Sets the threshold heart rate, put into [`THRESHOLD_HR_RANGE`], or clears it.
    pub fn set_threshold_hr(&mut self, bpm: Option<i64>) {
        self.threshold_hr =
            bpm.map(|bpm| clamp_u16(bpm, THRESHOLD_HR_RANGE.0, THRESHOLD_HR_RANGE.1));
    }

    /// One press of the threshold heart rate stepper. With none set, the first press sets
    /// 160 bpm.
    pub fn change_threshold_hr(&mut self, delta: i32) {
        let bpm = self
            .threshold_hr
            .map_or(i64::from(THRESHOLD_HR_START), |bpm| {
                i64::from(bpm) + i64::from(delta)
            });
        self.set_threshold_hr(Some(bpm));
    }

    /// The eight built-in ranges the threshold pace suggests; `None` without a threshold pace.
    #[must_use]
    pub fn suggestion(&self) -> Option<[PaceRange; 8]> {
        self.threshold_pace.and_then(|pace| suggest(pace).ok())
    }

    /// Takes the suggested ranges for the eight built-in zones. Their names and the user's own
    /// zones stay as they are. Returns whether there was a suggestion.
    pub fn apply_suggestion(&mut self) -> bool {
        let Some(ranges) = self.suggestion() else {
            return false;
        };
        for (zone, range) in self.builtin.iter_mut().zip(ranges) {
            zone.range = range;
        }
        true
    }

    /// The rows of the Pace tab, in list order.
    #[must_use]
    pub fn rows(&self, units: Units) -> Vec<view::PaceZoneRow> {
        let suggestion = self.suggestion();
        self.iter()
            .enumerate()
            .map(|(index, (zone_ref, zone))| {
                let suggested = suggestion.and_then(|ranges| ranges.get(index).copied());
                view::PaceZoneRow {
                    name: zone.name.clone(),
                    builtin: matches!(zone_ref, ZoneRef::Builtin(_)),
                    slow: fields::pace_text(zone.range.slow(), units),
                    fast: fields::pace_text(zone.range.fast(), units),
                    range: range_text(zone.range, units),
                    speeds: speeds_text(zone.range, units),
                    mid_speed: int(zone.range.mid_speed().centi_kmh()),
                    can_reset: self.can_reset(index),
                    suggested: suggested.map_or_else(String::new, |r| {
                        format!(
                            "{}–{}",
                            fields::pace_text(r.fast(), units),
                            fields::pace_text(r.slow(), units)
                        )
                    }),
                    suggested_speeds: suggested.map_or_else(String::new, |r| speeds_text(r, units)),
                    changes: suggested.is_some_and(|r| r != zone.range),
                }
            })
            .collect()
    }
}

fn clamp_u16(value: i64, low: u16, high: u16) -> u16 {
    u16::try_from(value.clamp(i64::from(low), i64::from(high))).unwrap_or(high)
}

/// The pace unit beside a pace: "/km" or "/mi".
#[must_use]
pub const fn pace_unit(units: Units) -> &'static str {
    match units {
        Units::Metric => "/km",
        Units::Imperial => "/mi",
    }
}

/// "6:00–7:00 /km": fast end first.
#[must_use]
pub fn range_text(range: PaceRange, units: Units) -> String {
    format!(
        "{}–{} {}",
        fields::pace_text(range.fast(), units),
        fields::pace_text(range.slow(), units),
        pace_unit(units)
    )
}

/// "10.0–8.6 km/h": the speeds of the two ends, fast end first as [`range_text`].
#[must_use]
pub fn speeds_text(range: PaceRange, units: Units) -> String {
    let label = fields::speed_label(range.fast_speed(), units);
    let unit = label.split_once(' ').map_or("", |(_, unit)| unit);
    let slow = fields::speed_label(range.slow_speed(), units);
    let slow = slow.split_once(' ').map_or(slow.as_str(), |(n, _)| n);
    let fast = label.split_once(' ').map_or(label.as_str(), |(n, _)| n);
    format!("{fast}–{slow} {unit}")
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use super::*;

    fn secs(zones: &PaceZones, index: usize) -> (u16, u16) {
        let (_, zone) = zones.get(index).expect("a zone");
        (
            zone.range.slow().secs_per_km(),
            zone.range.fast().secs_per_km(),
        )
    }

    fn json(zones: &PaceZones) -> String {
        serde_json::to_string(zones).expect("serialises")
    }

    fn read(text: &str) -> PaceZones {
        serde_json::from_str(text).expect("reads")
    }

    #[test]
    fn the_defaults_are_the_eight_built_in_zones_of_the_slow_table() {
        let zones = PaceZones::default();
        assert_eq!(zones.len(), 8);
        let names: Vec<&str> = zones.iter().map(|(_, z)| z.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Recovery",
                "Easy",
                "Steady",
                "Tempo",
                "Threshold",
                "Interval",
                "Repetition",
                "Sprint"
            ]
        );
        assert_eq!(secs(&zones, 3), (420, 360), "tempo ends at 6:00 /km");
        assert_eq!(secs(&zones, 7), (315, 300), "sprint ends at 12.0 km/h");
        assert_eq!((zones.threshold_pace(), zones.threshold_hr()), (None, None));
        assert!(!zones.can_reset(0) && zones.can_add());
        assert_eq!(
            zones.speed_of(ZoneRef::Builtin(ZoneKey::Tempo)),
            Some(Speed::from_centi_kmh(929))
        );
    }

    #[test]
    fn an_end_takes_the_other_along_and_stops_at_the_bounds() {
        let mut zones = PaceZones::default();
        // Tempo 7:00 to 6:00. The fast end moved past the slow end takes it along.
        zones.set_fast(3, 500);
        assert_eq!(secs(&zones, 3), (500, 500));
        // The slow end moved past the fast end takes that along.
        zones.set_slow(3, 250);
        assert_eq!(secs(&zones, 3), (250, 250));
        // Up to the other end nothing else moves.
        zones.set_slow(3, 300);
        zones.set_fast(3, 250);
        assert_eq!(secs(&zones, 3), (300, 250));
        // One step past the other end, from each side.
        zones.set_fast(3, 301);
        assert_eq!(secs(&zones, 3), (301, 301));
        zones.set_slow(3, 300);
        assert_eq!(secs(&zones, 3), (300, 300));
        // The bounds: 30:00 and 1:30 per kilometre; one past each stays at the bound.
        zones.set_slow(3, 1800);
        zones.set_fast(3, 90);
        assert_eq!(secs(&zones, 3), (1800, 90));
        zones.set_slow(3, 1801);
        zones.set_fast(3, 89);
        assert_eq!(secs(&zones, 3), (1800, 90));
        zones.set_slow(3, i64::MAX);
        zones.set_fast(3, i64::MIN);
        assert_eq!(secs(&zones, 3), (1800, 90));
        // Steps of the stepper.
        zones.reset(3);
        zones.change_slow(3, 1, Units::Metric);
        zones.change_fast(3, -1, Units::Metric);
        assert_eq!(secs(&zones, 3), (425, 355));
        assert!(zones.can_reset(3));
        // No such zone: nothing happens.
        zones.change_slow(99, 1, Units::Metric);
        zones.set_fast(99, 300);
    }

    #[test]
    fn a_press_moves_the_shown_pace_by_five_seconds_in_either_unit() {
        let pace = |secs| Pace::from_secs_per_km(secs);
        assert_eq!(stepped(pace(300), 1, Units::Metric), 305);
        assert_eq!(stepped(pace(301), -2, Units::Metric), 291);
        // 8:00 a mile, down to 7:00 and back: each press within a second of its five.
        let mut now = fields::parse_pace("8:00", Units::Imperial).expect("a pace");
        let shown = |pace: Pace| {
            i64::try_from(times_km_per_mile(u64::from(pace.secs_per_km())).expect("fits"))
                .expect("fits")
        };
        let mut meant = 480;
        for step in [-1; 12].into_iter().chain([1; 12]) {
            let secs = stepped(now, step, Units::Imperial);
            now = pace(u16::try_from(secs).expect("in range"));
            meant += i64::from(step) * i64::from(PACE_STEP_S);
            assert!(
                (shown(now) - meant).abs() <= 1,
                "{} for {meant}",
                shown(now)
            );
        }
        assert_eq!(fields::pace_text(now, Units::Imperial), "8:00");
        // Several presses at once are as many single ones; the ends do not overflow.
        assert_eq!(stepped(pace(298), -4, Units::Imperial), 286);
        assert_eq!(stepped(pace(10), i32::MIN, Units::Imperial), 0);
        assert!(stepped(pace(u16::MAX), i32::MAX, Units::Imperial) > 1_000_000);
    }

    #[test]
    fn zones_may_overlap_and_leave_gaps() {
        let mut zones = PaceZones::default();
        // Easy reaches into steady, and a gap opens between recovery and easy.
        zones.set_fast(1, 430);
        zones.set_slow(1, 520);
        assert_eq!(secs(&zones, 0), (600, 540));
        assert_eq!(secs(&zones, 1), (520, 430));
        assert_eq!(secs(&zones, 2), (480, 420));
    }

    #[test]
    fn a_name_is_cut_at_its_limit_and_an_empty_one_is_not_kept() {
        let mut zones = PaceZones::default();
        let at_limit = "a".repeat(MAX_ZONE_NAME_CHARS);
        zones.rename(0, &at_limit);
        assert_eq!(
            zones.get(0).map(|(_, z)| z.name.clone()),
            Some(at_limit.clone())
        );
        zones.rename(0, &"a".repeat(MAX_ZONE_NAME_CHARS + 1));
        assert_eq!(zones.get(0).map(|(_, z)| z.name.clone()), Some(at_limit));
        // A built-in zone renamed to nothing has its own name again.
        zones.rename(0, "   ");
        assert_eq!(zones.get(0).map(|(_, z)| z.name.as_str()), Some("Recovery"));
        // An own zone keeps the name it had.
        let own = zones.add().expect("room");
        zones.rename(own, "  Marathon  ");
        zones.rename(own, "");
        assert_eq!(
            zones.get(own).map(|(_, z)| z.name.as_str()),
            Some("Marathon")
        );
    }

    #[test]
    fn own_zones_are_limited_and_their_ids_are_never_used_twice() {
        let mut zones = PaceZones::default();
        for n in 1..=MAX_CUSTOM_ZONES {
            assert_eq!(zones.add(), Some(7 + n), "{n}");
        }
        assert_eq!(zones.len(), 16);
        assert!(!zones.can_add());
        assert_eq!(zones.add(), None, "one past the limit");
        assert_eq!(zones.len(), 16);
        // The last own zone is deleted and a new one made: a new id.
        let last = zones.get(15).map(|(r, _)| r).expect("a zone");
        assert_eq!(zones.delete(15), Some(last));
        let again = zones.add().expect("room again");
        let new = zones.get(again).map(|(r, _)| r).expect("a zone");
        assert_ne!(new, last);
        assert_eq!(zones.speed_of(last), None, "the deleted zone is gone");
        assert_eq!(zones.index_of(new), Some(15));
        // Built-in zones are never deleted, and there is nothing past the end.
        assert_eq!(zones.delete(0), None);
        assert_eq!(zones.delete(7), None);
        assert_eq!(zones.delete(16), None);
        assert_eq!(zones.len(), 16);
    }

    #[test]
    fn a_built_in_zone_resets_to_the_default_and_an_own_zone_does_not() {
        let mut zones = PaceZones::default();
        zones.rename(4, "LT");
        zones.set_fast(4, 300);
        assert!(zones.can_reset(4));
        zones.reset(4);
        assert_eq!(
            zones.get(4).map(|(_, z)| z.name.as_str()),
            Some("Threshold")
        );
        assert_eq!(secs(&zones, 4), (360, 345));
        assert!(!zones.can_reset(4));
        let own = zones.add().expect("room");
        zones.set_fast(own, 200);
        assert!(!zones.can_reset(own));
        zones.reset(own);
        assert_eq!(secs(&zones, own), (540, 200));
    }

    #[test]
    fn the_threshold_pace_is_optional_bounded_and_refused_outside_its_range() {
        let mut zones = PaceZones::default();
        assert_eq!(zones.suggestion(), None);
        assert!(!zones.apply_suggestion());
        // The first press of the stepper starts slow.
        zones.change_threshold_pace(-1, Units::Metric);
        assert_eq!(zones.threshold_pace(), Some(Pace::from_secs_per_km(420)));
        // The bounds are accepted; one past each is refused with a sentence and changes
        // nothing.
        for secs in [150, 900] {
            assert_eq!(
                zones.set_threshold_pace(Some(Pace::from_secs_per_km(secs))),
                Ok(())
            );
        }
        for secs in [149, 901, 0, u16::MAX] {
            assert_eq!(
                zones.set_threshold_pace(Some(Pace::from_secs_per_km(secs))),
                Err(ThresholdOutOfRange),
                "{secs}"
            );
            assert_eq!(zones.threshold_pace(), Some(Pace::from_secs_per_km(900)));
        }
        // The stepper stops at the bounds.
        zones.change_threshold_pace(1, Units::Metric);
        assert_eq!(zones.threshold_pace(), Some(Pace::from_secs_per_km(900)));
        assert_eq!(
            zones.set_threshold_pace(Some(Pace::from_secs_per_km(150))),
            Ok(())
        );
        zones.change_threshold_pace(-1, Units::Metric);
        assert_eq!(zones.threshold_pace(), Some(Pace::from_secs_per_km(150)));
        // Cleared again.
        assert_eq!(zones.set_threshold_pace(None), Ok(()));
        assert_eq!(zones.threshold_pace(), None);
    }

    #[test]
    fn the_suggestion_changes_the_built_in_zones_only_when_it_is_applied() {
        let mut zones = PaceZones::default();
        zones.rename(5, "VO2");
        let own = zones.add().expect("room");
        zones.set_fast(own, 250);
        assert_eq!(
            zones.set_threshold_pace(Some(Pace::from_secs_per_km(265))),
            Ok(())
        );
        // Shown, not applied.
        let rows = zones.rows(Units::Metric);
        assert_eq!(rows[5].range, "5:30–5:45 /km");
        assert_eq!(rows[5].suggested, "3:50–4:10");
        assert_eq!(rows[5].suggested_speeds, "15.7–14.4 km/h");
        assert!(rows[5].changes);
        assert_eq!(rows[own].suggested, "", "an own zone has no suggestion");
        assert!(!rows[own].changes);
        assert_eq!(secs(&zones, 5), (345, 330));
        // Applied: the ranges change, the names and the own zone do not.
        assert!(zones.apply_suggestion());
        assert_eq!(secs(&zones, 5), (250, 230));
        assert_eq!(secs(&zones, 6), (230, 210));
        assert_eq!(secs(&zones, 4), (270, 260));
        assert_eq!(zones.get(5).map(|(_, z)| z.name.as_str()), Some("VO2"));
        assert_eq!(secs(&zones, own), (540, 250));
        // Afterwards every value is still editable, and nothing is left to change.
        assert!(zones.rows(Units::Metric).iter().all(|r| !r.changes));
        zones.change_fast(5, -1, Units::Metric);
        assert_eq!(secs(&zones, 5), (250, 225));
    }

    #[test]
    fn the_threshold_heart_rate_is_optional_and_kept_in_its_range() {
        let mut zones = PaceZones::default();
        zones.change_threshold_hr(1);
        assert_eq!(zones.threshold_hr(), Some(160));
        zones.set_threshold_hr(Some(177));
        zones.change_threshold_hr(-1);
        assert_eq!(zones.threshold_hr(), Some(176));
        for (typed, kept) in [(80, 80), (79, 80), (220, 220), (221, 220), (0, 80)] {
            zones.set_threshold_hr(Some(typed));
            assert_eq!(zones.threshold_hr(), Some(kept), "{typed}");
        }
        zones.set_threshold_hr(Some(i64::MAX));
        assert_eq!(zones.threshold_hr(), Some(220));
        zones.set_threshold_hr(None);
        assert_eq!(zones.threshold_hr(), None);
    }

    #[test]
    fn rows_show_pace_and_speed_in_the_chosen_units() {
        let zones = PaceZones::default();
        let metric = zones.rows(Units::Metric);
        assert_eq!(metric[3].name, "Tempo");
        assert_eq!(
            (metric[3].slow.as_str(), metric[3].fast.as_str()),
            ("7:00", "6:00")
        );
        assert_eq!(metric[3].range, "6:00–7:00 /km");
        assert_eq!(metric[3].speeds, "10.0–8.6 km/h");
        assert_eq!(metric[3].mid_speed, 929);
        assert!(metric[3].builtin && !metric[3].can_reset);
        let imperial = zones.rows(Units::Imperial);
        assert_eq!(imperial[3].range, "9:39–11:16 /mi");
        assert_eq!(imperial[3].speeds, "6.2–5.3 mph");
    }

    #[test]
    fn the_stored_form_round_trips_and_is_pinned() {
        let mut zones = PaceZones::default();
        zones.rename(1, "Jog");
        zones.set_fast(1, 470);
        let own = zones.add().expect("room");
        zones.rename(own, "Marathon");
        // The fast end first: the slow end never passes it.
        zones.set_fast(own, 380);
        zones.set_slow(own, 400);
        assert_eq!(
            zones.set_threshold_pace(Some(Pace::from_secs_per_km(265))),
            Ok(())
        );
        zones.set_threshold_hr(Some(176));
        let text = json(&zones);
        assert_eq!(read(&text), zones);
        assert!(
            text.contains(r#"{"key":"easy","name":"Jog","slow":540,"fast":470}"#),
            "{text}"
        );
        let Some((ZoneRef::Custom(id), _)) = zones.get(own) else {
            panic!("an own zone");
        };
        let stored = format!(
            r#"{{"id":"{:032x}","name":"Marathon","slow":400,"fast":380}}"#,
            id.as_u128()
        );
        assert!(text.contains(&stored), "{text}");
        let next = format!(r#""next-id":"{:032x}""#, id.as_u128() + 1);
        assert!(text.contains(&next), "{text}");
        assert!(
            text.contains(r#""threshold-pace":265,"threshold-hr":176"#),
            "{text}"
        );
    }

    #[test]
    fn a_damaged_stored_form_costs_the_damaged_entry_only() {
        let zones = read(
            r#"{"zones":[
                {"key":"tempo","name":"","slow":300,"fast":400},
                {"key":"easy","name":"Jog","slow":500,"fast":450},
                {"key":"marathon","name":"Unknown key","slow":400,"fast":380},
                {"id":"00000000000000000000000000000009","name":"Mine","slow":400,"fast":380},
                {"id":"00000000000000000000000000000009","name":"Same id","slow":400,"fast":380},
                {"id":"0000000000000000000000000000000a","name":"Inverted","slow":300,"fast":380},
                {"id":"short","name":"Bad id","slow":400,"fast":380},
                {"name":"Neither","slow":400,"fast":380}
            ],"next-id":"junk","threshold-pace":20,"threshold-hr":300}"#,
        );
        // Tempo: an empty name and an inverted range, so its defaults.
        assert_eq!(zones.get(3).map(|(_, z)| z.name.as_str()), Some("Tempo"));
        assert_eq!(secs(&zones, 3), (420, 360));
        assert_eq!(zones.get(1).map(|(_, z)| z.name.as_str()), Some("Jog"));
        assert_eq!(secs(&zones, 1), (500, 450));
        assert_eq!(zones.len(), 9, "one usable own zone");
        assert_eq!(zones.get(8).map(|(_, z)| z.name.as_str()), Some("Mine"));
        assert_eq!((zones.threshold_pace(), zones.threshold_hr()), (None, None));
        // A new zone has an id of its own.
        let mut zones = zones;
        let old = zones.get(8).map(|(r, _)| r);
        let new = zones.add().and_then(|i| zones.get(i).map(|(r, _)| r));
        assert!(new.is_some() && new != old);
    }

    #[test]
    fn nothing_stored_and_more_own_zones_than_the_limit_both_load() {
        assert_eq!(read("{}"), PaceZones::default());
        let many: Vec<String> = (1..=MAX_CUSTOM_ZONES + 1)
            .map(|n| format!(r#"{{"id":"{n:032x}","name":"Z{n}","slow":400,"fast":380}}"#))
            .collect();
        let zones = read(&format!(r#"{{"zones":[{}]}}"#, many.join(",")));
        assert_eq!(
            zones.len(),
            8 + MAX_CUSTOM_ZONES,
            "one past the limit is dropped"
        );
        assert!(!zones.can_add());
    }
}
