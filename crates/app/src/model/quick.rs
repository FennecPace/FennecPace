//! The quick speed and incline buttons: the user's lists, their limits, their repair at load
//! and the editing in Settings (feature `quick-button-editor`).
//!
//! A quick button is only a shortcut for a requested target. A tap goes the way of every
//! requested speed or incline (`UiIntent::RequestSpeed` / `RequestIncline`), through the belt
//! controller that clamps to the user's cap and the machine range; a button above the cap or
//! the machine maximum is shown locked and its tap is dropped (see `App::quick_tap`). Nothing
//! here can widen what is sent.

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};

/// Fewest and most buttons in one list.
pub const QUICK_COUNT: (usize, usize) = (3, 8);

/// Which list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuickAxis {
    /// Speed, 0.01 km/h.
    Speed,
    /// Incline, 0.1 %.
    Incline,
}

impl QuickAxis {
    /// Lowest and highest value of a button, in the stored unit: 1.0 to 25.0 km/h, -5.0 to
    /// 20.0 %. Both are on the step grid.
    #[must_use]
    pub const fn range(self) -> (i32, i32) {
        match self {
            Self::Speed => (100, 2500),
            Self::Incline => (-50, 200),
        }
    }

    /// The step of a value, in the stored unit: 0.1 km/h, 0.5 %.
    #[must_use]
    pub const fn step(self) -> i32 {
        match self {
            Self::Speed => 10,
            Self::Incline => 5,
        }
    }

    /// The list of a new installation, and after "Reset to defaults".
    #[must_use]
    pub fn defaults(self) -> Vec<i32> {
        match self {
            Self::Speed => DEFAULT_QUICK_SPEEDS
                .iter()
                .copied()
                .map(i32::from)
                .collect(),
            Self::Incline => DEFAULT_QUICK_INCLINES
                .iter()
                .copied()
                .map(i32::from)
                .collect(),
        }
    }
}

/// Default quick speeds, 0.01 km/h.
pub const DEFAULT_QUICK_SPEEDS: [u16; 7] = [400, 600, 800, 1000, 1200, 1400, 1600];

/// Default quick inclines, 0.1 %.
pub const DEFAULT_QUICK_INCLINES: [i16; 8] = [0, 10, 20, 30, 50, 80, 100, 120];

/// The word under a quick speed: what the speed is for a runner, by band (the defaults read
/// walk, brisk, easy, steady, tempo, fast, hard).
#[must_use]
pub const fn speed_word(centi_kmh: i32) -> &'static str {
    match centi_kmh {
        ..500 => "walk",
        500..700 => "brisk",
        700..900 => "easy",
        900..1100 => "steady",
        1100..1300 => "tempo",
        1300..1500 => "fast",
        _ => "hard",
    }
}

/// A list put right: every value snapped to the nearest step (halves away from zero) and
/// clamped into the range, duplicates dropped, sorted ascending, at most
/// [`QUICK_COUNT`]`.1` (the lowest kept). Fewer than [`QUICK_COUNT`]`.0` left: the defaults.
#[must_use]
pub fn repaired(axis: QuickAxis, values: impl IntoIterator<Item = f64>) -> Vec<i32> {
    let (low, high) = axis.range();
    let step = f64::from(axis.step());
    let mut list: Vec<i32> = values
        .into_iter()
        .filter(|v| v.is_finite())
        .map(|v| {
            let snapped = (v / step).round() * step;
            // Clamped in f64 first: the cast is exact.
            snapped.clamp(f64::from(low), f64::from(high)) as i32
        })
        .collect();
    list.sort_unstable();
    list.dedup();
    list.truncate(QUICK_COUNT.1);
    if list.len() < QUICK_COUNT.0 {
        return axis.defaults();
    }
    list
}

/// A stored speed list put right (see [`repaired`]).
#[must_use]
pub fn repaired_speeds(list: &[u16]) -> Vec<u16> {
    repaired(QuickAxis::Speed, list.iter().copied().map(f64::from))
        .into_iter()
        .filter_map(|v| u16::try_from(v).ok())
        .collect()
}

/// A stored incline list put right (see [`repaired`]).
#[must_use]
pub fn repaired_inclines(list: &[i16]) -> Vec<i16> {
    repaired(QuickAxis::Incline, list.iter().copied().map(f64::from))
        .into_iter()
        .filter_map(|v| i16::try_from(v).ok())
        .collect()
}

/// One entry as it may stand in a hand-edited file: a number, or anything else (dropped).
#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Number(f64),
    Other(IgnoredAny),
}

/// The list as it may stand in a file: an array, or anything else (the defaults).
#[derive(Deserialize)]
#[serde(untagged)]
enum RawList {
    Items(Vec<Entry>),
    Other(IgnoredAny),
}

fn read_list<'de, D: Deserializer<'de>>(axis: QuickAxis, d: D) -> Result<Vec<i32>, D::Error> {
    Ok(match RawList::deserialize(d)? {
        RawList::Items(items) => repaired(
            axis,
            items.into_iter().filter_map(|entry| match entry {
                Entry::Number(v) => Some(v),
                Entry::Other(_) => None,
            }),
        ),
        RawList::Other(_) => axis.defaults(),
    })
}

/// Reads a stored speed list leniently: never fails, repairs what it finds (see
/// [`repaired`]).
///
/// # Errors
///
/// Only an error of the reader itself.
pub fn deserialize_speeds<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u16>, D::Error> {
    Ok(read_list(QuickAxis::Speed, d)?
        .into_iter()
        .filter_map(|v| u16::try_from(v).ok())
        .collect())
}

/// Reads a stored incline list leniently, as [`deserialize_speeds`].
///
/// # Errors
///
/// Only an error of the reader itself.
pub fn deserialize_inclines<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<i16>, D::Error> {
    Ok(read_list(QuickAxis::Incline, d)?
        .into_iter()
        .filter_map(|v| i16::try_from(v).ok())
        .collect())
}

/// One editing step on a list, from the Settings editor. Each returns the changed list and
/// the place of the selected button in it, or `None` when it changes nothing (a limit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// Moves the selected value by this many steps, past values already in the list.
    Step(i32),
    /// Adds the first free value above the selected one (else below it), and selects it.
    Add,
    /// Removes the selected value.
    Remove,
    /// The defaults.
    Reset,
}

/// Applies `edit` to `list` (sorted, unique, within the limits) with `selected` chosen.
#[must_use]
pub fn edit(
    axis: QuickAxis,
    list: &[i32],
    selected: usize,
    edit: Edit,
) -> Option<(Vec<i32>, usize)> {
    let (low, high) = axis.range();
    let step = axis.step();
    let selected = selected.min(list.len().saturating_sub(1));
    let current = *list.get(selected)?;
    let free = |v: i32| (low..=high).contains(&v) && !list.contains(&v);
    let (mut next, chosen) = match edit {
        Edit::Reset => {
            let defaults = axis.defaults();
            return (defaults != list).then_some((defaults, 0));
        }
        Edit::Remove => {
            if list.len() <= QUICK_COUNT.0 {
                return None;
            }
            let mut next = list.to_vec();
            next.remove(selected);
            let chosen = selected.min(next.len() - 1);
            return Some((next, chosen));
        }
        Edit::Add => {
            if list.len() >= QUICK_COUNT.1 {
                return None;
            }
            let up = (1..).map(|n| current + n * step).take_while(|&v| v <= high);
            let down = (1..).map(|n| current - n * step).take_while(|&v| v >= low);
            let value = up.chain(down).find(|&v| free(v))?;
            let mut next = list.to_vec();
            next.push(value);
            (next, value)
        }
        Edit::Step(steps) => {
            if steps == 0 {
                return None;
            }
            let direction = steps.signum() * step;
            let mut value = current
                .saturating_add(steps.saturating_mul(step))
                .clamp(low, high);
            while list.contains(&value) && value != current {
                value += direction;
            }
            if value == current || !free(value) {
                return None;
            }
            let mut next = list.to_vec();
            next[selected] = value;
            (next, value)
        }
    };
    next.sort_unstable();
    let chosen = next.iter().position(|&v| v == chosen).unwrap_or(0);
    Some((next, chosen))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speeds(list: &[f64]) -> Vec<i32> {
        repaired(QuickAxis::Speed, list.iter().copied())
    }

    #[test]
    fn defaults_are_within_the_limits_and_keep_today_s_words() {
        for axis in [QuickAxis::Speed, QuickAxis::Incline] {
            let defaults = axis.defaults();
            assert_eq!(
                repaired(axis, defaults.iter().map(|&v| f64::from(v))),
                defaults
            );
        }
        let words: Vec<_> = DEFAULT_QUICK_SPEEDS
            .iter()
            .map(|&v| speed_word(i32::from(v)))
            .collect();
        assert_eq!(
            words,
            ["walk", "brisk", "easy", "steady", "tempo", "fast", "hard"]
        );
    }

    #[test]
    fn speed_words_change_at_their_band_limits() {
        assert_eq!(speed_word(100), "walk");
        assert_eq!(speed_word(499), "walk");
        assert_eq!(speed_word(500), "brisk");
        assert_eq!(speed_word(1499), "fast");
        assert_eq!(speed_word(1500), "hard");
        assert_eq!(speed_word(2500), "hard");
    }

    #[test]
    fn repair_clamps_to_the_range() {
        // One below the lowest, the extremes, one above the highest: clamped, then merged.
        assert_eq!(speeds(&[90.0, 2510.0, 1000.0]), [100, 1000, 2500]);
        assert_eq!(speeds(&[-1e300, 1e300, 1000.0]), [100, 1000, 2500]);
        assert_eq!(
            repaired(QuickAxis::Incline, [-55.0, 205.0, 0.0]),
            [-50, 0, 200]
        );
    }

    #[test]
    fn repair_snaps_to_the_step() {
        // 0.1 km/h: 10.04 to 10.0, 10.05 to 10.1 (half away from zero).
        assert_eq!(speeds(&[1004.0, 1005.0, 1200.0]), [1000, 1010, 1200]);
        // 0.5 %: 1.2 to 1.0, 1.3 to 1.5, -0.3 to -0.5.
        assert_eq!(
            repaired(QuickAxis::Incline, [12.0, 13.0, -3.0]),
            [-5, 10, 15]
        );
    }

    #[test]
    fn repair_drops_duplicates_and_sorts() {
        assert_eq!(
            speeds(&[1200.0, 800.0, 1200.0, 1201.0, 600.0]),
            [600, 800, 1200]
        );
    }

    #[test]
    fn repair_keeps_the_lowest_eight() {
        let nine: Vec<f64> = (1..=9).map(|n| f64::from(n * 100)).collect();
        assert_eq!(speeds(&nine), [100, 200, 300, 400, 500, 600, 700, 800]);
    }

    #[test]
    fn repair_falls_back_to_the_defaults_below_three() {
        // Two left after merging duplicates; none; not finite.
        assert_eq!(speeds(&[800.0, 800.0, 1000.0]), QuickAxis::Speed.defaults());
        assert_eq!(speeds(&[]), QuickAxis::Speed.defaults());
        assert_eq!(
            speeds(&[f64::NAN, f64::INFINITY, 800.0]),
            QuickAxis::Speed.defaults()
        );
        // Exactly three is enough.
        assert_eq!(speeds(&[800.0, 900.0, 1000.0]), [800, 900, 1000]);
    }

    fn apply(list: &[i32], selected: usize, e: Edit) -> Option<(Vec<i32>, usize)> {
        edit(QuickAxis::Speed, list, selected, e)
    }

    #[test]
    fn step_moves_the_value_and_keeps_the_list_sorted() {
        let list = [600, 800, 1000];
        assert_eq!(
            apply(&list, 1, Edit::Step(1)),
            Some((vec![600, 810, 1000], 1))
        );
        // Past a neighbour: the selection follows the value.
        assert_eq!(
            apply(&list, 1, Edit::Step(21)),
            Some((vec![600, 1000, 1010], 2))
        );
        // Onto a neighbour: it skips over it.
        assert_eq!(
            apply(&list, 1, Edit::Step(20)),
            Some((vec![600, 1000, 1010], 2))
        );
        assert_eq!(apply(&list, 1, Edit::Step(0)), None);
    }

    #[test]
    fn step_stops_at_the_range() {
        assert_eq!(
            apply(&[100, 200, 300], 0, Edit::Step(-1)),
            None,
            "1.0 km/h is the lowest"
        );
        assert_eq!(apply(&[100, 200, 2500], 2, Edit::Step(1)), None);
        // A large step lands on the limit.
        assert_eq!(
            apply(&[100, 200, 300], 2, Edit::Step(i32::MAX)),
            Some((vec![100, 200, 2500], 2))
        );
        // The limit taken by the top value: nothing free above, nothing changes.
        assert_eq!(apply(&[100, 2490, 2500], 1, Edit::Step(1)), None);
        assert_eq!(
            edit(QuickAxis::Incline, &[-50, 0, 200], 0, Edit::Step(-1)),
            None
        );
    }

    #[test]
    fn add_takes_the_next_free_value_up_to_eight() {
        assert_eq!(
            apply(&[600, 610, 800], 0, Edit::Add),
            Some((vec![600, 610, 620, 800], 2))
        );
        // Nothing free above: below.
        assert_eq!(
            apply(&[100, 2490, 2500], 2, Edit::Add),
            Some((vec![100, 2480, 2490, 2500], 1))
        );
        let eight = [100, 200, 300, 400, 500, 600, 700, 800];
        assert_eq!(apply(&eight, 0, Edit::Add), None, "eight is the most");
        let seven = &eight[..7];
        assert_eq!(apply(seven, 6, Edit::Add).map(|(l, _)| l.len()), Some(8));
    }

    #[test]
    fn remove_keeps_at_least_three() {
        assert_eq!(
            apply(&[600, 800, 1000, 1200], 3, Edit::Remove),
            Some((vec![600, 800, 1000], 2))
        );
        assert_eq!(
            apply(&[600, 800, 1000], 0, Edit::Remove),
            None,
            "three is the fewest"
        );
    }

    #[test]
    fn reset_brings_the_defaults_back() {
        assert_eq!(
            apply(&[600, 800, 1000], 1, Edit::Reset),
            Some((QuickAxis::Speed.defaults(), 0))
        );
        assert_eq!(apply(&QuickAxis::Speed.defaults(), 1, Edit::Reset), None);
    }

    #[test]
    fn a_selection_past_the_end_means_the_last() {
        assert_eq!(
            apply(&[600, 800, 1000], 9, Edit::Step(1)),
            Some((vec![600, 800, 1010], 2))
        );
        assert_eq!(apply(&[], 0, Edit::Step(1)), None);
    }
}
