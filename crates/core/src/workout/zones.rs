//! Pace zones: named ranges of pace that a step can ask for instead of a fixed speed.
//!
//! - [`ZoneKey`]: the eight built-in zones, slowest first. Their keys are stable: templates
//!   and workout files refer to them by key.
//! - [`ZoneRef`]: a built-in zone by key, or a zone of the user's own by its [`ZoneId`].
//! - [`PaceRange`]: a zone's slow end and fast end. Ranges of different zones may overlap and
//!   may leave gaps: the only rules are that the slow end is not faster than the fast end and
//!   that both lie in [`PACE_BOUNDS`].
//! - [`PaceRange::mid_speed`]: the speed a zone stands for, the middle of its two ends as
//!   speeds. A step that asks for a zone runs at that speed.
//! - [`default_range`]: the table a new user starts with. It is slow on purpose: nobody is
//!   assumed to be fast, and every value lies at or below 12.0 km/h (5:00 /km).
//! - [`suggest`]: the eight ranges as shares of a threshold speed ([`THRESHOLD_SHARES`]).
//!
//! Plain arithmetic on whole seconds per kilometre and 0.01 km/h; no clock, no I/O. Nothing
//! here reaches the belt by itself: a zone becomes an ordinary desired speed, which the belt
//! controller clamps, snaps, ramps and gates like any other.

use std::fmt;

use crate::units::{Pace, Speed};

/// Speed in 0.01 km/h times pace in s/km.
const CENTI_KMH_TIMES_SECS_PER_KM: u64 = 360_000;

/// The fastest and the slowest pace a zone end may have, in seconds per kilometre: 1:30 /km
/// (40.0 km/h) and 30:00 /km (2.0 km/h).
pub const PACE_BOUNDS: (u16, u16) = (90, 1800);

/// The fastest and the slowest threshold pace [`suggest`] accepts, in seconds per kilometre:
/// 2:30 /km and 15:00 /km. Inside it every suggested end lies inside [`PACE_BOUNDS`].
pub const THRESHOLD_BOUNDS: (u16, u16) = (150, 900);

/// A built-in zone. The order is from the slowest to the fastest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ZoneKey {
    /// Very easy running between efforts and on rest days.
    Recovery,
    /// Everyday easy running.
    Easy,
    /// Steady running, above easy.
    Steady,
    /// Tempo running: sustained, controlled.
    Tempo,
    /// Around the threshold pace.
    Threshold,
    /// Efforts of about a minute and longer.
    Interval,
    /// Short efforts of 30 seconds and less.
    Repetition,
    /// Strides and flying sprints.
    Sprint,
}

impl ZoneKey {
    /// Every built-in zone, slowest first.
    pub const ALL: [Self; 8] = [
        Self::Recovery,
        Self::Easy,
        Self::Steady,
        Self::Tempo,
        Self::Threshold,
        Self::Interval,
        Self::Repetition,
        Self::Sprint,
    ];

    /// The stable key, used in stored workouts, workout files and the shorthand. Never
    /// changes.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Recovery => "recovery",
            Self::Easy => "easy",
            Self::Steady => "steady",
            Self::Tempo => "tempo",
            Self::Threshold => "threshold",
            Self::Interval => "interval",
            Self::Repetition => "repetition",
            Self::Sprint => "sprint",
        }
    }

    /// The zone with this key (exact, lower case).
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|zone| zone.key() == key)
    }

    /// The name the zone starts with; the user may rename it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Recovery => "Recovery",
            Self::Easy => "Easy",
            Self::Steady => "Steady",
            Self::Tempo => "Tempo",
            Self::Threshold => "Threshold",
            Self::Interval => "Interval",
            Self::Repetition => "Repetition",
            Self::Sprint => "Sprint",
        }
    }

    /// Position in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Identifier of a zone the user made: a 128-bit value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ZoneId(u128);

impl ZoneId {
    /// Wraps a value.
    #[must_use]
    pub const fn from_u128(id: u128) -> Self {
        Self(id)
    }

    /// Returns the value.
    #[must_use]
    pub const fn as_u128(self) -> u128 {
        self.0
    }
}

/// Which zone a step asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ZoneRef {
    /// A built-in zone. Every installation has it, so it means the reader's own zone of that
    /// key: a workout written "at threshold" runs at each runner's threshold.
    Builtin(ZoneKey),
    /// A zone the user made. Only the installation it was made on knows it.
    Custom(ZoneId),
}

/// Why two paces are not a zone's range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RangeError {
    /// An end lies outside [`PACE_BOUNDS`].
    OutOfBounds,
    /// The slow end is faster than the fast end.
    Inverted,
}

impl fmt::Display for RangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OutOfBounds => "a zone end lies outside 1:30 to 30:00 per kilometre",
            Self::Inverted => "the slow end is faster than the fast end",
        })
    }
}

impl std::error::Error for RangeError {}

/// A zone's range: from its slow end to its fast end. Both lie in [`PACE_BOUNDS`] and the slow
/// end is not faster than the fast end; the two may be equal (a zone of one pace).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaceRange {
    slow: u16,
    fast: u16,
}

impl PaceRange {
    /// A range from `slow` to `fast`, both in seconds per kilometre.
    ///
    /// # Errors
    ///
    /// [`RangeError::OutOfBounds`] if an end lies outside [`PACE_BOUNDS`];
    /// [`RangeError::Inverted`] if `slow` is the faster pace (the smaller number).
    pub const fn new(slow: u16, fast: u16) -> Result<Self, RangeError> {
        let (fastest, slowest) = PACE_BOUNDS;
        if slow < fastest || slow > slowest || fast < fastest || fast > slowest {
            return Err(RangeError::OutOfBounds);
        }
        if slow < fast {
            return Err(RangeError::Inverted);
        }
        Ok(Self { slow, fast })
    }

    /// The slow end.
    #[must_use]
    pub const fn slow(self) -> Pace {
        Pace::from_secs_per_km(self.slow)
    }

    /// The fast end.
    #[must_use]
    pub const fn fast(self) -> Pace {
        Pace::from_secs_per_km(self.fast)
    }

    /// The speed at the slow end, rounded to 0.01 km/h.
    #[must_use]
    pub const fn slow_speed(self) -> Speed {
        speed_of(self.slow)
    }

    /// The speed at the fast end, rounded to 0.01 km/h.
    #[must_use]
    pub const fn fast_speed(self) -> Speed {
        speed_of(self.fast)
    }

    /// The speed the zone stands for: the middle between the speeds of its two ends, rounded
    /// to 0.01 km/h. Never zero and never above 40.0 km/h, by [`PACE_BOUNDS`]. The machine's
    /// speed step is applied where the target is resolved ([`super::target::resolve`]).
    #[must_use]
    pub const fn mid_speed(self) -> Speed {
        // (360000 / slow + 360000 / fast) / 2 = 180000 * (slow + fast) / (slow * fast).
        let (slow, fast) = (self.slow as u64, self.fast as u64);
        let numerator = CENTI_KMH_TIMES_SECS_PER_KM / 2 * (slow + fast);
        let denominator = slow * fast;
        // At most 4000 by the bounds, so the cast keeps the value.
        Speed::from_centi_kmh(((numerator + denominator / 2) / denominator) as u16)
    }
}

/// The speed of a pace inside [`PACE_BOUNDS`], rounded to 0.01 km/h.
const fn speed_of(secs_per_km: u16) -> Speed {
    let secs = secs_per_km as u64;
    // At most 4000 by the bounds, so the cast keeps the value.
    Speed::from_centi_kmh(((CENTI_KMH_TIMES_SECS_PER_KM + secs / 2) / secs) as u16)
}

/// The range a built-in zone starts with, in seconds per kilometre (slow end, fast end).
///
/// A beginner's table, slow on purpose: the tempo zone ends at 6:00 /km, the sprint zone at
/// 5:00 /km (12.0 km/h, below the app's default speed limit), and each zone begins where the one
/// before it ends. The user changes it to their own paces.
const DEFAULT_RANGES: [(u16, u16); 8] = [
    (600, 540), // recovery   10:00 to 9:00
    (540, 480), // easy        9:00 to 8:00
    (480, 420), // steady      8:00 to 7:00
    (420, 360), // tempo       7:00 to 6:00
    (360, 345), // threshold   6:00 to 5:45
    (345, 330), // interval    5:45 to 5:30
    (330, 315), // repetition  5:30 to 5:15
    (315, 300), // sprint      5:15 to 5:00
];

/// The range `zone` starts with. See the table's own comment for the choice.
#[must_use]
pub const fn default_range(zone: ZoneKey) -> PaceRange {
    let (slow, fast) = DEFAULT_RANGES[zone.index()];
    PaceRange { slow, fast }
}

/// Each built-in zone as a share of the threshold speed, in percent: slow end, fast end.
///
/// A zone's pace end is the threshold pace divided by the share, rounded to a whole second.
/// Recovery to threshold follow one another without a gap; between threshold and interval
/// there is one (102 to 106 %), as zones need not touch. For a threshold of 4:25 /km the
/// interval zone comes out at 4:10 to 3:50 /km and the repetition zone at 3:50 to 3:30.
pub const THRESHOLD_SHARES: [(u16, u16); 8] = [
    (60, 72),   // recovery
    (72, 84),   // easy
    (84, 92),   // steady
    (92, 98),   // tempo
    (98, 102),  // threshold
    (106, 115), // interval
    (115, 126), // repetition
    (126, 140), // sprint
];

/// A threshold pace [`suggest`] cannot work with: outside [`THRESHOLD_BOUNDS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThresholdOutOfRange;

impl fmt::Display for ThresholdOutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a threshold pace lies between 2:30 and 15:00 per kilometre")
    }
}

impl std::error::Error for ThresholdOutOfRange {}

/// The eight built-in ranges for a runner with this threshold pace, in the order of
/// [`ZoneKey::ALL`], by [`THRESHOLD_SHARES`].
///
/// # Errors
///
/// [`ThresholdOutOfRange`] if the pace lies outside [`THRESHOLD_BOUNDS`].
pub fn suggest(threshold: Pace) -> Result<[PaceRange; 8], ThresholdOutOfRange> {
    let secs = threshold.secs_per_km();
    if !(THRESHOLD_BOUNDS.0..=THRESHOLD_BOUNDS.1).contains(&secs) {
        return Err(ThresholdOutOfRange);
    }
    let pace_at = |share: u16| {
        let (secs, share) = (u32::from(secs), u32::from(share));
        // At most 900 * 100 / 60 = 1500, so it fits.
        u16::try_from((secs * 100 + share / 2) / share).unwrap_or(u16::MAX)
    };
    let (fastest, slowest) = PACE_BOUNDS;
    Ok(THRESHOLD_SHARES.map(|(slow_share, fast_share)| {
        // Inside the bounds for every accepted threshold; clamped all the same, so that the
        // range holds its invariant whatever the tables say.
        let slow = pace_at(slow_share).clamp(fastest, slowest);
        let fast = pace_at(fast_share).clamp(fastest, slow);
        PaceRange { slow, fast }
    }))
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test setup with known-good input")]
mod tests {
    use super::*;

    fn range(slow: u16, fast: u16) -> PaceRange {
        PaceRange::new(slow, fast).expect("a range")
    }

    fn pairs(ranges: [PaceRange; 8]) -> [(u16, u16); 8] {
        ranges.map(|r| (r.slow().secs_per_km(), r.fast().secs_per_km()))
    }

    #[test]
    fn keys_are_stable_and_parse_back() {
        let keys: Vec<&str> = ZoneKey::ALL.iter().map(|z| z.key()).collect();
        assert_eq!(
            keys,
            [
                "recovery",
                "easy",
                "steady",
                "tempo",
                "threshold",
                "interval",
                "repetition",
                "sprint"
            ]
        );
        for zone in ZoneKey::ALL {
            assert_eq!(ZoneKey::from_key(zone.key()), Some(zone));
            assert_eq!(ZoneKey::ALL[zone.index()], zone);
        }
        assert_eq!(ZoneKey::from_key("Tempo"), None, "exact, lower case");
        assert_eq!(ZoneKey::from_key(""), None);
    }

    #[test]
    fn the_default_table_is_slow_and_pinned() {
        let table = ZoneKey::ALL.map(default_range);
        assert_eq!(
            pairs(table),
            [
                (600, 540),
                (540, 480),
                (480, 420),
                (420, 360),
                (360, 345),
                (345, 330),
                (330, 315),
                (315, 300),
            ]
        );
        // What a step in each zone runs at, 0.01 km/h.
        assert_eq!(
            table.map(|r| r.mid_speed().centi_kmh()),
            [633, 708, 804, 929, 1022, 1067, 1117, 1171]
        );
        // Tempo is no faster than 6:00 /km.
        assert!(default_range(ZoneKey::Tempo).fast().secs_per_km() >= 360);
        for (i, r) in table.iter().enumerate() {
            // Each range is valid by the public rule and nothing is above 12.0 km/h.
            assert_eq!(
                PaceRange::new(r.slow().secs_per_km(), r.fast().secs_per_km()),
                Ok(*r)
            );
            assert!(r.fast_speed().centi_kmh() <= 1200, "{i}");
            // From recovery to sprint both ends and the middle only get faster.
            if let Some(next) = table.get(i + 1) {
                assert!(next.slow() <= r.slow() && next.fast() < r.fast(), "{i}");
                assert!(next.mid_speed() > r.mid_speed(), "{i}");
            }
        }
    }

    #[test]
    fn a_range_is_bounded_and_ordered() {
        // The bounds themselves are allowed, one past each is not.
        assert!(PaceRange::new(1800, 90).is_ok());
        assert_eq!(PaceRange::new(1801, 90), Err(RangeError::OutOfBounds));
        assert_eq!(PaceRange::new(1800, 89), Err(RangeError::OutOfBounds));
        assert_eq!(PaceRange::new(0, 0), Err(RangeError::OutOfBounds));
        assert_eq!(PaceRange::new(u16::MAX, 300), Err(RangeError::OutOfBounds));
        // Equal ends are a zone of one pace; the slow end may not be the faster one.
        assert!(PaceRange::new(300, 300).is_ok());
        assert_eq!(PaceRange::new(299, 300), Err(RangeError::Inverted));
    }

    #[test]
    fn the_middle_is_the_middle_of_the_two_speeds() {
        // 6:00 and 5:00 /km are 10.0 and 12.0 km/h: 11.0, not the speed of 5:30 (10.9).
        assert_eq!(range(360, 300).mid_speed(), Speed::from_centi_kmh(1100));
        assert_eq!(range(360, 360).mid_speed(), Speed::from_centi_kmh(1000));
        // The bounds: 2.0 and 40.0 km/h, and their middle. Never zero, no overflow.
        assert_eq!(range(1800, 1800).mid_speed(), Speed::from_centi_kmh(200));
        assert_eq!(range(90, 90).mid_speed(), Speed::from_centi_kmh(4000));
        assert_eq!(range(1800, 90).mid_speed(), Speed::from_centi_kmh(2100));
        assert_eq!(range(1800, 90).slow_speed(), Speed::from_centi_kmh(200));
        assert_eq!(range(1800, 90).fast_speed(), Speed::from_centi_kmh(4000));
    }

    #[test]
    fn a_threshold_of_4_25_gives_intervals_from_4_10_to_3_50() {
        let zones = suggest(Pace::from_secs_per_km(265)).expect("in range");
        assert_eq!(
            pairs(zones),
            [
                (442, 368), // recovery    7:22 to 6:08
                (368, 315), // easy        6:08 to 5:15
                (315, 288), // steady      5:15 to 4:48
                (288, 270), // tempo       4:48 to 4:30
                (270, 260), // threshold   4:30 to 4:20
                (250, 230), // interval    4:10 to 3:50
                (230, 210), // repetition  3:50 to 3:30
                (210, 189), // sprint      3:30 to 3:09
            ]
        );
    }

    #[test]
    fn a_threshold_of_7_00_gives_a_slow_runner_slow_zones() {
        let zones = suggest(Pace::from_secs_per_km(420)).expect("in range");
        assert_eq!(
            pairs(zones),
            [
                (700, 583), // recovery   11:40 to 9:43
                (583, 500), // easy        9:43 to 8:20
                (500, 457), // steady      8:20 to 7:37
                (457, 429), // tempo       7:37 to 7:09
                (429, 412), // threshold   7:09 to 6:52
                (396, 365), // interval    6:36 to 6:05
                (365, 333), // repetition  6:05 to 5:33
                (333, 300), // sprint      5:33 to 5:00
            ]
        );
    }

    #[test]
    fn the_threshold_is_bounded_and_its_ends_give_valid_ranges() {
        for secs in [THRESHOLD_BOUNDS.0, THRESHOLD_BOUNDS.1] {
            let zones = suggest(Pace::from_secs_per_km(secs)).expect("a bound is allowed");
            for (i, r) in zones.iter().enumerate() {
                assert_eq!(
                    PaceRange::new(r.slow().secs_per_km(), r.fast().secs_per_km()),
                    Ok(*r),
                    "threshold {secs}, zone {i}"
                );
                if let Some(next) = zones.get(i + 1) {
                    assert!(
                        next.mid_speed() > r.mid_speed(),
                        "threshold {secs}, zone {i}"
                    );
                }
            }
        }
        // The fastest threshold: sprint ends at 1:47 /km; the slowest: recovery starts at 25:00.
        let fastest = suggest(Pace::from_secs_per_km(150)).expect("in range");
        assert_eq!(fastest[7].fast().secs_per_km(), 107);
        let slowest = suggest(Pace::from_secs_per_km(900)).expect("in range");
        assert_eq!(slowest[0].slow().secs_per_km(), 1500);
        // One past each bound, zero and the largest value are refused.
        for secs in [149, 901, 0, u16::MAX] {
            assert_eq!(
                suggest(Pace::from_secs_per_km(secs)),
                Err(ThresholdOutOfRange),
                "{secs}"
            );
        }
    }
}
