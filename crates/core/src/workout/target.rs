//! Turning a step [`Target`] into a belt speed at run time.
//!
//! Pace targets (direct or named) get the "today" offset added, are converted to a speed and
//! snapped to the machine increment by [`Pace::to_speed`]. Speed targets are snapped to the same
//! grid. A zone target runs at the speed stored with it, snapped to the grid; it is a pace to
//! the runner, so the "today" offset shifts it like a pace (worked out on the exact speed,
//! without rounding to a whole second in between). Clamping to caps and machine range is not
//! done here.

use std::collections::BTreeMap;

use super::model::{PaceId, Target};
use crate::units::{CENTI_KMH_TIMES_SECS_PER_KM, Pace, Speed, div_round};

/// The user's named paces (Easy, Steady, Tempo, ...), looked up by id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaceTable {
    paces: BTreeMap<PaceId, Pace>,
}

impl PaceTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores `pace` under `id`, replacing an earlier value.
    pub fn insert(&mut self, id: PaceId, pace: Pace) {
        self.paces.insert(id, pace);
    }

    /// The pace stored under `id`.
    #[must_use]
    pub fn get(&self, id: PaceId) -> Option<Pace> {
        self.paces.get(&id).copied()
    }
}

/// Signed shift of every pace target, in seconds per kilometre. Positive is slower (easier),
/// negative is faster. Speed targets are not shifted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TodayOffset(i16);

impl TodayOffset {
    /// No shift.
    pub const NONE: Self = Self(0);

    /// An offset of `secs_per_km` seconds per kilometre.
    #[must_use]
    pub const fn from_secs_per_km(secs_per_km: i16) -> Self {
        Self(secs_per_km)
    }

    /// The offset in seconds per kilometre.
    #[must_use]
    pub const fn secs_per_km(self) -> i16 {
        self.0
    }

    /// `pace` shifted by this offset. `None` when the result is zero or negative; a result above
    /// [`u16::MAX`] saturates (slower is the safe side).
    #[must_use]
    pub fn apply(self, pace: Pace) -> Option<Pace> {
        let shifted = i32::from(pace.secs_per_km()) + i32::from(self.0);
        if shifted <= 0 {
            return None;
        }
        Some(Pace::from_secs_per_km(
            u16::try_from(shifted).unwrap_or(u16::MAX),
        ))
    }
}

/// Why a target has no belt speed. The engine then states no speed for the step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolveError {
    /// A named pace that is not in the [`PaceTable`].
    UnknownPace(PaceId),
    /// The pace, after the offset, is zero or less, or faster than any representable speed.
    PaceOutOfRange,
}

/// What a target means for the belt right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetSpeed {
    /// Run at `speed`, already on the machine grid.
    Speed {
        /// Belt speed on the machine grid.
        speed: Speed,
        /// The pace the belt really runs at that speed, for display. `None` at zero speed.
        belt_pace: Option<Pace>,
    },
    /// Leave the speed as it is.
    Keep,
    /// No speed could be worked out; see the error.
    Unresolved(ResolveError),
}

impl TargetSpeed {
    /// The belt speed, if there is one.
    #[must_use]
    pub const fn speed(self) -> Option<Speed> {
        match self {
            Self::Speed { speed, .. } => Some(speed),
            Self::Keep | Self::Unresolved(_) => None,
        }
    }
}

/// Resolves `target` with the pace table, the today offset and the machine speed `increment`
/// (zero means 0.01 km/h).
#[must_use]
pub fn resolve(
    target: Target,
    paces: &PaceTable,
    offset: TodayOffset,
    increment: Speed,
) -> TargetSpeed {
    let pace = match target {
        Target::Keep => return TargetSpeed::Keep,
        Target::Speed(speed) | Target::NoTarget { speed } => {
            return on_grid(speed.snap(increment));
        }
        Target::Zone { speed, .. } => return zone_speed(speed, offset, increment),
        Target::Pace(pace) => pace,
        Target::Named(id) => match paces.get(id) {
            Some(pace) => pace,
            None => return TargetSpeed::Unresolved(ResolveError::UnknownPace(id)),
        },
    };
    if pace.secs_per_km() == 0 {
        return TargetSpeed::Unresolved(ResolveError::PaceOutOfRange);
    }
    match offset.apply(pace).and_then(|p| p.to_speed(increment)) {
        Some(speed) => on_grid(speed),
        None => TargetSpeed::Unresolved(ResolveError::PaceOutOfRange),
    }
}

/// A zone's speed with the today offset applied to its pace: `360000 / (360000 / speed +
/// offset)`, as one division, then snapped to the grid. Without an offset, and at zero speed
/// (which has no pace), the speed itself.
fn zone_speed(speed: Speed, offset: TodayOffset, increment: Speed) -> TargetSpeed {
    let centi = speed.centi_kmh();
    if offset == TodayOffset::NONE || centi == 0 {
        return on_grid(speed.snap(increment));
    }
    let shift = i64::from(offset.secs_per_km()) * i64::from(centi);
    let denominator = match CENTI_KMH_TIMES_SECS_PER_KM.checked_add_signed(shift) {
        Some(denominator) if denominator > 0 => denominator,
        _ => return TargetSpeed::Unresolved(ResolveError::PaceOutOfRange),
    };
    let shifted = div_round(CENTI_KMH_TIMES_SECS_PER_KM * u64::from(centi), denominator);
    match u16::try_from(shifted) {
        Ok(shifted) => on_grid(Speed::from_centi_kmh(shifted).snap(increment)),
        Err(_) => TargetSpeed::Unresolved(ResolveError::PaceOutOfRange),
    }
}

fn on_grid(speed: Speed) -> TargetSpeed {
    TargetSpeed::Speed {
        speed,
        belt_pace: speed.to_pace(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workout::zones::{ZoneKey, ZoneRef};

    const GRID: Speed = Speed::from_centi_kmh(10);

    fn pace(secs: u16) -> Target {
        Target::Pace(Pace::from_secs_per_km(secs))
    }

    fn speed_of(target: Target, offset: i16) -> TargetSpeed {
        resolve(
            target,
            &PaceTable::new(),
            TodayOffset::from_secs_per_km(offset),
            GRID,
        )
    }

    #[test]
    fn pace_target_resolves_to_the_grid_and_reports_the_belt_pace() {
        let expected = TargetSpeed::Speed {
            speed: Speed::from_centi_kmh(1330),
            belt_pace: Some(Pace::from_secs_per_km(271)),
        };
        assert_eq!(speed_of(pace(270), 0), expected);
    }

    #[test]
    fn named_pace_resolves_through_the_table() {
        let id = PaceId::from_u128(7);
        let mut table = PaceTable::new();
        table.insert(id, Pace::from_secs_per_km(215));
        let got = resolve(Target::Named(id), &table, TodayOffset::NONE, GRID);
        assert_eq!(got.speed(), Some(Speed::from_centi_kmh(1670)));
    }

    #[test]
    fn unknown_named_pace_is_unresolved() {
        let id = PaceId::from_u128(7);
        assert_eq!(
            speed_of(Target::Named(id), 0),
            TargetSpeed::Unresolved(ResolveError::UnknownPace(id))
        );
    }

    #[test]
    fn speed_target_is_snapped_and_not_offset() {
        let got = speed_of(Target::Speed(Speed::from_centi_kmh(1253)), 30);
        assert_eq!(got.speed(), Some(Speed::from_centi_kmh(1250)));
    }

    fn zone(centi: u16) -> Target {
        Target::Zone {
            zone: ZoneRef::Builtin(ZoneKey::Tempo),
            speed: Speed::from_centi_kmh(centi),
        }
    }

    #[test]
    fn zone_target_runs_at_its_stored_speed_on_the_grid() {
        assert_eq!(
            speed_of(zone(929), 0).speed(),
            Some(Speed::from_centi_kmh(930))
        );
        assert_eq!(
            speed_of(zone(1000), 0).speed(),
            Some(Speed::from_centi_kmh(1000))
        );
        // On a machine with 0.5 km/h steps.
        let coarse = resolve(
            zone(929),
            &PaceTable::new(),
            TodayOffset::NONE,
            Speed::from_centi_kmh(50),
        );
        assert_eq!(coarse.speed(), Some(Speed::from_centi_kmh(950)));
        // A stored speed of zero stays zero, as a speed target does; it is never a failure.
        assert_eq!(speed_of(zone(0), 0).speed(), Some(Speed::ZERO));
        assert_eq!(speed_of(zone(0), 5).speed(), Some(Speed::ZERO));
    }

    #[test]
    fn the_today_offset_shifts_a_zone_like_a_pace() {
        // 10.0 km/h is 6:00 /km. 5 s easier: 6:05, 9.86 km/h -> 9.9. 5 s harder: 5:55, 10.14 -> 10.1.
        assert_eq!(
            speed_of(zone(1000), 5).speed(),
            Some(Speed::from_centi_kmh(990))
        );
        assert_eq!(
            speed_of(zone(1000), -5).speed(),
            Some(Speed::from_centi_kmh(1010))
        );
        // The largest shifts and speeds overflow nowhere: the slowest result is a crawl,
        // faster than any pace is unresolved.
        assert_eq!(
            speed_of(zone(u16::MAX), i16::MAX).speed(),
            Some(Speed::from_centi_kmh(10))
        );
        assert_eq!(
            speed_of(zone(u16::MAX), i16::MIN),
            TargetSpeed::Unresolved(ResolveError::PaceOutOfRange)
        );
        assert_eq!(
            speed_of(zone(1000), -360),
            TargetSpeed::Unresolved(ResolveError::PaceOutOfRange)
        );
    }

    #[test]
    fn keep_has_no_speed() {
        assert_eq!(speed_of(Target::Keep, 0), TargetSpeed::Keep);
    }

    #[test]
    fn offset_shifts_the_pace_before_conversion() {
        // 4:30 + 5 s = 4:35 -> 13.09 km/h -> 13.1.
        assert_eq!(
            speed_of(pace(270), 5).speed(),
            Some(Speed::from_centi_kmh(1310))
        );
        // 4:30 - 5 s = 4:25 -> 13.58 km/h -> 13.6.
        assert_eq!(
            speed_of(pace(270), -5).speed(),
            Some(Speed::from_centi_kmh(1360))
        );
    }

    #[test]
    fn offset_to_exactly_zero_is_unresolved() {
        assert_eq!(
            speed_of(pace(5), -5),
            TargetSpeed::Unresolved(ResolveError::PaceOutOfRange)
        );
    }

    #[test]
    fn offset_below_zero_is_unresolved() {
        assert_eq!(
            speed_of(pace(1), i16::MIN),
            TargetSpeed::Unresolved(ResolveError::PaceOutOfRange)
        );
    }

    #[test]
    fn offset_above_max_pace_saturates() {
        let off = TodayOffset::from_secs_per_km(i16::MAX);
        assert_eq!(
            off.apply(Pace::from_secs_per_km(u16::MAX)),
            Some(Pace::from_secs_per_km(u16::MAX))
        );
        assert_eq!(speed_of(pace(u16::MAX), i16::MAX).speed(), Some(GRID));
    }

    #[test]
    fn pace_zero_is_unresolved() {
        assert_eq!(
            speed_of(pace(0), 10),
            TargetSpeed::Unresolved(ResolveError::PaceOutOfRange)
        );
    }

    #[test]
    fn pace_too_fast_for_any_speed_is_unresolved() {
        let got = resolve(pace(5), &PaceTable::new(), TodayOffset::NONE, Speed::ZERO);
        assert_eq!(got, TargetSpeed::Unresolved(ResolveError::PaceOutOfRange));
    }

    #[test]
    fn increment_zero_uses_hundredths() {
        let got = resolve(pace(270), &PaceTable::new(), TodayOffset::NONE, Speed::ZERO);
        assert_eq!(got.speed(), Some(Speed::from_centi_kmh(1333)));
    }
}
