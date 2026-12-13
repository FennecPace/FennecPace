//! Heart-rate zones (feature `heart-rate-zones`): five zones from the maximum heart rate.
//!
//! - **Defaults.** Zone boundaries at 50, 60, 70, 80, 90 and 100 % of the maximum, rounded to
//!   whole bpm: zone n covers `round(p(n) * max) ..= round(p(n + 1) * max) - 1`, zone 5 ends at the
//!   maximum. While the zones are at their defaults they follow the maximum when it changes.
//! - **Custom.** Moving a boundary stores all five lows explicitly ([`HrZones::custom`]); from
//!   then on a new maximum only moves the top of zone 5. A move that ends exactly on the
//!   defaults goes back to "defaults", so the zones follow the maximum again.
//! - **Limits.** Maximum heart rate [`HR_MAX_RANGE`]. Zones stay ordered and do not overlap,
//!   each at least 1 bpm wide: a boundary moves at most to its neighbours and stops there
//!   (clamped, never pushing the neighbour). With custom zones the maximum stays at or above
//!   the low of zone 5.
//!
//! Zones are display only: nothing here reaches the belt.

use serde::{Deserialize, Serialize};

use super::view::{self, HrZone, int};

/// Lowest and highest maximum heart rate the settings accept, bpm.
pub const HR_MAX_RANGE: (u16, u16) = (100, 230);
/// Maximum heart rate the app starts with, bpm.
pub const DEFAULT_HR_MAX: u16 = 190;
/// Zone names, lowest first.
pub const ZONE_NAMES: [&str; 5] = ["Recovery", "Easy", "Aerobic", "Threshold", "Maximum"];
/// Zone lows in percent of a threshold heart rate, for [`HrZones::suggested_lows`].
const THRESHOLD_PERCENT: [u32; 5] = [65, 81, 90, 95, 106];

/// Default zone lows in percent of the maximum.
const DEFAULT_PERCENT: [u32; 5] = [50, 60, 70, 80, 90];

/// The stored zone setup: the maximum and, once a boundary was moved, the five zone lows
/// (strictly rising, the top one at most the maximum).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct HrZones {
    /// Maximum heart rate, bpm.
    pub max: u16,
    /// The lows of zones 1 to 5; `None` = the defaults.
    pub custom: Option<[u16; 5]>,
}

impl Default for HrZones {
    fn default() -> Self {
        Self {
            max: DEFAULT_HR_MAX,
            custom: None,
        }
    }
}

impl HrZones {
    /// The default lows for `max`, rounded half up.
    #[must_use]
    pub fn default_lows(max: u16) -> [u16; 5] {
        DEFAULT_PERCENT.map(|p| {
            let scaled = (u32::from(max) * p + 50) / 100;
            u16::try_from(scaled).unwrap_or(u16::MAX)
        })
    }

    /// The lows of zones 1 to 5 in force.
    #[must_use]
    pub fn lows(&self) -> [u16; 5] {
        self.custom.unwrap_or_else(|| Self::default_lows(self.max))
    }

    /// `(low, high)` of each zone, lowest first.
    #[must_use]
    pub fn bounds(&self) -> [(u16, u16); 5] {
        let lows = self.lows();
        std::array::from_fn(|i| {
            let high = lows
                .get(i + 1)
                .map_or(self.max, |next| next.saturating_sub(1));
            (lows[i], high)
        })
    }

    /// Whether the lows are valid for `max`: rising by at least 1 bpm, the top one at most `max`.
    fn valid(lows: &[u16; 5], max: u16) -> bool {
        lows[0] > 0 && lows.windows(2).all(|w| w[0] < w[1]) && lows[4] <= max
    }

    /// The same setup inside its limits: the maximum clamped, custom lows that do not fit
    /// dropped (back to the defaults). Applied after loading a settings file.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.max = self.max.clamp(HR_MAX_RANGE.0, HR_MAX_RANGE.1);
        if self
            .custom
            .is_some_and(|lows| !Self::valid(&lows, self.max))
        {
            self.custom = None;
        }
        self
    }

    /// Changes the maximum by `delta` bpm, clamped to [`HR_MAX_RANGE`]; with custom zones also
    /// kept at or above the low of zone 5 (zone 5 at least 1 bpm). Default zones follow the new
    /// maximum.
    pub fn change_max(&mut self, delta: i32) {
        let low = match self.custom {
            Some(lows) => HR_MAX_RANGE.0.max(lows[4]),
            None => HR_MAX_RANGE.0,
        };
        self.max = super::settings::step_u16(self.max, delta, low, HR_MAX_RANGE.1);
    }

    /// Moves the upper boundary of zone `number` (1 to 4) by `delta` bpm, that is the low of
    /// zone `number + 1`. Clamped so every zone keeps at least 1 bpm; any other number is ignored.
    pub fn change_upper(&mut self, number: i32, delta: i32) {
        let Some(i) = usize::try_from(number).ok().filter(|n| (1..=4).contains(n)) else {
            return;
        };
        let mut lows = self.lows();
        // The low of zone i + 1 (index i) stays above the low of zone i and below the next one.
        let floor = lows[i - 1].saturating_add(1);
        let ceiling = lows
            .get(i + 1)
            .map_or(self.max, |next| next.saturating_sub(1));
        lows[i] = super::settings::step_u16(lows[i], delta, floor, ceiling);
        self.custom = (lows != Self::default_lows(self.max)).then_some(lows);
    }

    /// The five zone lows a threshold heart rate suggests: 65, 81, 90, 95 and 106 % of it,
    /// rounded to whole bpm. Zone 4 ("Threshold") then spans 95 to 105 % of the threshold and
    /// zone 5 begins above it.
    ///
    /// # Errors
    ///
    /// A sentence when the lows do not fit under the maximum heart rate set (zone 5 would
    /// begin above it): the maximum has to be raised first.
    pub fn suggested_lows(&self, threshold: u16) -> Result<[u16; 5], &'static str> {
        let lows = THRESHOLD_PERCENT.map(|p| {
            let scaled = (u32::from(threshold) * p + 50) / 100;
            u16::try_from(scaled).unwrap_or(u16::MAX)
        });
        if Self::valid(&lows, self.max) {
            Ok(lows)
        } else {
            Err("Zone 5 would begin above your maximum heart rate. Raise the maximum first.")
        }
    }

    /// Takes the lows a threshold heart rate suggests. Returns whether they fit.
    pub fn apply_suggested(&mut self, threshold: u16) -> bool {
        let Ok(lows) = self.suggested_lows(threshold) else {
            return false;
        };
        self.custom = (lows != Self::default_lows(self.max)).then_some(lows);
        true
    }

    /// `(low, high)` of each zone for these lows under the maximum set.
    #[must_use]
    pub fn bounds_of(&self, lows: &[u16; 5]) -> [(u16, u16); 5] {
        std::array::from_fn(|i| {
            let high = lows
                .get(i + 1)
                .map_or(self.max, |next| next.saturating_sub(1));
            (lows[i], high)
        })
    }

    /// Back to the defaults for the current maximum.
    pub const fn reset(&mut self) {
        self.custom = None;
    }

    /// The zone of `bpm`, 1 to 5; `None` for 0 (no reading) and below zone 1. Above the
    /// maximum counts as zone 5.
    #[must_use]
    pub fn zone_of(&self, bpm: u16) -> Option<usize> {
        if bpm == 0 {
            return None;
        }
        self.lows()
            .iter()
            .rposition(|&low| bpm >= low)
            .map(|i| i + 1)
    }

    /// The five zones for the `Settings` global.
    #[must_use]
    pub fn view(&self) -> Vec<HrZone> {
        self.bounds()
            .iter()
            .zip(ZONE_NAMES)
            .enumerate()
            .map(|(i, (&(low, high), name))| HrZone {
                number: int(i + 1),
                name: name.to_owned(),
                low: i32::from(low),
                high: i32::from(high),
            })
            .collect()
    }

    /// Time in each zone for heart-rate samples `(time, bpm)` in time order; each sample stands
    /// for the time since the one before it (the first for its own time since 0). Samples
    /// without a reading (`None` or 0) count in no zone and not in the total.
    #[must_use]
    pub fn time_in_zones(
        &self,
        samples: impl IntoIterator<Item = (std::time::Duration, Option<u16>)>,
    ) -> Vec<view::ZoneTime> {
        let mut times = [std::time::Duration::ZERO; 5];
        let mut with_hr = std::time::Duration::ZERO;
        let mut before = std::time::Duration::ZERO;
        for (time, bpm) in samples {
            let span = time.saturating_sub(before);
            before = time;
            let Some(bpm) = bpm.filter(|&b| b > 0) else {
                continue;
            };
            with_hr = with_hr.saturating_add(span);
            if let Some(zone) = self.zone_of(bpm) {
                times[zone - 1] = times[zone - 1].saturating_add(span);
            }
        }
        self.view()
            .into_iter()
            .zip(times)
            .map(|(zone, time)| view::ZoneTime {
                number: zone.number,
                name: zone.name,
                low: zone.low,
                high: zone.high,
                time_s: view::secs(time),
                share: share(time, with_hr),
            })
            .collect()
    }
}

/// `part` of `whole` in 0.1 %, rounded; 0 for an empty whole.
fn share(part: std::time::Duration, whole: std::time::Duration) -> i32 {
    let whole = whole.as_millis();
    if whole == 0 {
        return 0;
    }
    int((part.as_millis() * 1000 + whole / 2) / whole)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn bounds(zones: &HrZones) -> Vec<(u16, u16)> {
        zones.bounds().to_vec()
    }

    #[test]
    fn defaults_are_fifty_to_hundred_percent_of_190() {
        let zones = HrZones::default();
        assert_eq!(zones.max, 190);
        assert_eq!(
            bounds(&zones),
            [(95, 113), (114, 132), (133, 151), (152, 170), (171, 190)]
        );
        let names: Vec<String> = zones.view().into_iter().map(|z| z.name).collect();
        assert_eq!(names, ZONE_NAMES);
    }

    #[test]
    fn defaults_round_half_up() {
        // 50 % of 101 = 50.5 -> 51, 70 % of 101 = 70.7 -> 71.
        assert_eq!(HrZones::default_lows(101), [51, 61, 71, 81, 91]);
    }

    #[test]
    fn max_clamps_at_its_limits() {
        let mut zones = HrZones {
            max: 101,
            custom: None,
        };
        zones.change_max(-1);
        assert_eq!(zones.max, 100, "min");
        zones.change_max(-1);
        assert_eq!(zones.max, 100, "one past min stays at min");
        zones.max = 229;
        zones.change_max(1);
        assert_eq!(zones.max, 230, "max");
        zones.change_max(1);
        assert_eq!(zones.max, 230, "one past max stays at max");
        zones.change_max(i32::MIN);
        assert_eq!(zones.max, 100, "a huge step saturates");
    }

    #[test]
    fn default_zones_follow_the_max() {
        let mut zones = HrZones::default();
        zones.change_max(10);
        assert_eq!(zones.max, 200);
        assert_eq!(zones.lows(), [100, 120, 140, 160, 180]);
        assert_eq!(zones.bounds()[4], (180, 200));
    }

    #[test]
    fn custom_zones_keep_their_boundaries_when_the_max_moves() {
        let mut zones = HrZones::default();
        zones.change_upper(2, 3);
        assert_eq!(zones.lows(), [95, 114, 136, 152, 171]);
        zones.change_max(10);
        assert_eq!(zones.lows(), [95, 114, 136, 152, 171]);
        assert_eq!(zones.bounds()[4], (171, 200));
    }

    #[test]
    fn custom_zones_hold_the_max_above_zone_five() {
        let mut zones = HrZones::default();
        zones.change_upper(4, 0); // no-op move keeps defaults
        assert!(zones.custom.is_none());
        zones.change_upper(4, 15); // zone 5 low 171 -> 186
        assert_eq!(zones.lows()[4], 186);
        zones.change_max(-50);
        assert_eq!(zones.max, 186, "zone 5 keeps 1 bpm");
        assert_eq!(zones.bounds()[4], (186, 186));
    }

    #[test]
    fn a_boundary_stops_at_its_neighbours() {
        let mut zones = HrZones::default();
        zones.change_upper(2, 100);
        assert_eq!(zones.bounds()[2], (151, 151), "zone 3 is 1 bpm wide");
        assert_eq!(zones.bounds()[1], (114, 150));
        zones.change_upper(2, -100);
        assert_eq!(zones.bounds()[1], (114, 114), "zone 2 is 1 bpm wide");
        zones.change_upper(4, 100);
        assert_eq!(zones.bounds()[4], (190, 190), "zone 5 ends at the max");
        zones.change_upper(1, -100);
        assert_eq!(zones.bounds()[0], (95, 95), "zone 1 is 1 bpm wide");
        let lows = zones.lows();
        assert!(
            lows.windows(2).all(|w| w[0] < w[1]),
            "still ordered: {lows:?}"
        );
    }

    #[test]
    fn crossing_a_neighbour_is_impossible() {
        let mut zones = HrZones::default();
        // Upper of zone 1 up past zone 2's top: stops at 1 bpm below the next boundary.
        zones.change_upper(1, 40);
        assert_eq!(zones.bounds()[1], (132, 132));
        assert_eq!(zones.bounds()[0], (95, 131));
    }

    #[test]
    fn zone_numbers_outside_one_to_four_are_ignored() {
        let mut zones = HrZones::default();
        for number in [0, 5, -1, i32::MAX] {
            zones.change_upper(number, 5);
        }
        assert_eq!(zones, HrZones::default());
    }

    #[test]
    fn moving_back_onto_the_defaults_follows_the_max_again() {
        let mut zones = HrZones::default();
        zones.change_upper(3, 1);
        assert!(zones.custom.is_some());
        zones.change_upper(3, -1);
        assert!(zones.custom.is_none());
    }

    #[test]
    fn reset_goes_back_to_defaults_for_the_current_max() {
        let mut zones = HrZones::default();
        zones.change_upper(1, 5);
        zones.change_max(10);
        zones.reset();
        assert_eq!(zones.lows(), HrZones::default_lows(200));
    }

    #[test]
    fn sanitizing_clamps_the_max_and_drops_bad_custom_lows() {
        let zones = HrZones {
            max: 400,
            custom: Some([100, 90, 140, 160, 180]),
        }
        .sanitized();
        assert_eq!(zones.max, 230);
        assert!(zones.custom.is_none(), "not rising");
        let zones = HrZones {
            max: 99,
            custom: Some([50, 60, 70, 80, 99]),
        }
        .sanitized();
        assert_eq!(zones.max, 100);
        assert_eq!(zones.custom, Some([50, 60, 70, 80, 99]), "fits below 100");
        let zones = HrZones {
            max: 150,
            custom: Some([0, 60, 70, 80, 90]),
        }
        .sanitized();
        assert!(zones.custom.is_none(), "zone 1 cannot start at 0");
    }

    #[test]
    fn zone_of_limits() {
        let zones = HrZones::default();
        assert_eq!(zones.zone_of(0), None, "0 = no reading");
        assert_eq!(zones.zone_of(94), None, "below zone 1");
        assert_eq!(zones.zone_of(95), Some(1));
        assert_eq!(zones.zone_of(113), Some(1));
        assert_eq!(zones.zone_of(114), Some(2));
        assert_eq!(zones.zone_of(190), Some(5));
        assert_eq!(
            zones.zone_of(255),
            Some(5),
            "above the max counts as zone 5"
        );
    }

    #[test]
    fn time_in_zones_counts_each_sample_since_the_one_before() {
        let zones = HrZones::default();
        let s = Duration::from_secs;
        let samples = [
            (s(1), Some(100)), // zone 1, 1 s
            (s(2), Some(140)), // zone 3, 1 s
            (s(3), None),      // dropout, not counted
            (s(4), Some(0)),   // 0 = no reading
            (s(5), Some(80)),  // below zone 1: in the total, in no zone
            (s(7), Some(255)), // zone 5, 2 s
        ];
        let times = zones.time_in_zones(samples);
        let secs: Vec<i32> = times.iter().map(|z| z.time_s).collect();
        assert_eq!(secs, [1, 0, 1, 0, 2]);
        // Total with a reading: 5 s.
        let shares: Vec<i32> = times.iter().map(|z| z.share).collect();
        assert_eq!(shares, [200, 0, 200, 0, 400]);
        assert_eq!(times[2].name, "Aerobic");
        assert_eq!((times[2].low, times[2].high), (133, 151));
    }

    #[test]
    fn time_in_zones_without_readings_is_all_zero() {
        let zones = HrZones::default();
        let times = zones.time_in_zones([]);
        assert_eq!(times.len(), 5);
        assert!(times.iter().all(|z| z.time_s == 0 && z.share == 0));
    }
}
