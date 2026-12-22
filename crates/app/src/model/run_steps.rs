//! The steps of a workout that repeats a run as it was done, from its sample series: for the
//! export of a done run as a workout file.
//!
//! The series is what the belt did, second by second: speeds that are held, and the belt on
//! its way between them. A step is a speed that was held ([`Rules::held_ms`]); the way to it
//! belongs to it, as in a workout, where a step begins with its ramp. A speed too short to be
//! held is still a step when it stands out ([`Rules::turn`]): a stride of a few seconds. A
//! step is cut again where the incline settles on another value. The belt standing at the
//! start and at the end is left out, and so is its way down to the stop.

use std::time::Duration;

use fennecpace_core::session::Sample;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target};

/// Below this the belt counts as standing, 0.01 km/h.
const STANDING: i32 = 30;

/// How a series is cut.
#[derive(Debug, Clone, Copy)]
struct Rules {
    /// Values this far apart are still the same one: what a machine reports wavers.
    spread: i32,
    /// A value counts as held from this time on.
    held_ms: u64,
    /// A value not held is a step when it stands out by this much on both sides.
    turn: i32,
    /// A way longer than this, with nothing held on it, is a step at its average.
    way_ms: u64,
}

/// For speeds, 0.01 km/h.
const SPEED: Rules = Rules {
    spread: 20,
    held_ms: 5_000,
    turn: 100,
    way_ms: 30_000,
};

/// For inclines, 0.1 %.
const INCLINE: Rules = Rules {
    spread: 2,
    held_ms: 5_000,
    turn: 20,
    way_ms: 30_000,
};

impl Rules {
    /// Rules that find fewer steps.
    const fn coarser(self) -> Self {
        Self {
            spread: self.spread * 2,
            held_ms: self.held_ms * 2,
            turn: self.turn * 2,
            way_ms: self.way_ms * 2,
        }
    }
}

/// One value of a series and the time it stands for.
#[derive(Debug, Clone, Copy)]
struct Point {
    value: i32,
    from_ms: u64,
    to_ms: u64,
}

/// A part of a series: up to this point (excluded), and its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    end: usize,
    value: i32,
}

fn length(points: &[Point]) -> u64 {
    match (points.first(), points.last()) {
        (Some(first), Some(last)) => last.to_ms.saturating_sub(first.from_ms),
        _ => 0,
    }
}

fn median(points: &[Point]) -> i32 {
    let mut values: Vec<i32> = points.iter().map(|p| p.value).collect();
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

/// The average over the time.
fn mean(points: &[Point]) -> i32 {
    let time = i64::try_from(length(points)).unwrap_or(i64::MAX).max(1);
    let sum: i64 = points
        .iter()
        .map(|p| i64::from(p.value) * i64::try_from(p.to_ms - p.from_ms).unwrap_or(0))
        .sum();
    i32::try_from((sum + time / 2).div_euclid(time)).unwrap_or(0)
}

/// Length of the first group of `points` whose values lie within `spread`.
fn group(points: &[Point], spread: i32) -> usize {
    let (mut low, mut high) = (i32::MAX, i32::MIN);
    points
        .iter()
        .take_while(|p| {
            (low, high) = (low.min(p.value), high.max(p.value));
            high - low <= spread
        })
        .count()
}

/// The values on the way from `before` over `way` to `after` that stand out by `turn` on both
/// sides, each with its last place on the way.
fn turns(before: i32, way: &[Point], after: i32, turn: i32) -> Vec<(usize, i32)> {
    let mut out = Vec::new();
    // The highest and the lowest value since the last turn, with their places.
    let (mut high, mut low) = ((0, before), (0, before));
    // Upwards, downwards, or not known yet.
    let mut up: Option<bool> = None;
    let values = way.iter().map(|p| p.value).chain([after]);
    for (at, value) in values.enumerate() {
        if value >= high.1 {
            high = (at, value);
        }
        if value <= low.1 {
            low = (at, value);
        }
        if up != Some(false) && high.1 - value >= turn {
            if up == Some(true) {
                out.push(high);
            }
            up = Some(false);
            low = (at, value);
        } else if up != Some(true) && value - low.1 >= turn {
            if up == Some(false) {
                out.push(low);
            }
            up = Some(true);
            high = (at, value);
        }
    }
    out
}

/// `points` cut into pieces. What is left behind the last piece is a way that leads nowhere.
fn cut(points: &[Point], rules: Rules) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let part = |from: usize, to: usize| points.get(from..to).unwrap_or_default();
    // Behind the last piece, and the group looked at.
    let (mut done, mut at) = (0, 0);
    while at < points.len() {
        let end = at + group(part(at, points.len()), rules.spread).max(1);
        let held = length(part(at, end)) >= rules.held_ms;
        if held || end == points.len() {
            // The way before a held value, or the one the series ends on.
            let way_end = if held { at } else { end };
            let way = part(done, way_end);
            let next = if held {
                median(part(at, end))
            } else {
                mean(way)
            };
            let first = way.first().map_or(next, |p| p.value);
            let before = out.last().map_or(first, |p| p.value);
            let last = way.last().map_or(next, |p| p.value);
            let after = if held { next } else { last };
            let start = done;
            for (place, value) in turns(before, way, after, rules.turn) {
                // The value behind the way is its own piece already.
                if place < way.len() {
                    done = start + place + 1;
                    out.push(Piece { end: done, value });
                }
            }
            let rest = part(done, way_end);
            if length(rest) >= rules.way_ms {
                done = way_end;
                out.push(Piece {
                    end: done,
                    value: mean(rest),
                });
            }
            if held {
                done = end;
                out.push(Piece { end, value: next });
            }
        }
        at = end;
    }
    out
}

/// Whether the belt moved at all: there is something to export.
#[must_use]
pub fn moved(samples: &[Sample]) -> bool {
    samples
        .iter()
        .any(|s| i32::from(s.speed.centi_kmh()) >= STANDING)
}

/// The steps that repeat the run of `samples` (in time order), at most `most`, each with a
/// time, a speed to 0.1 km/h and the incline, if the machine reported one. Empty: the belt
/// never moved.
#[must_use]
pub fn steps(samples: &[Sample], most: usize) -> Vec<Block> {
    let (mut speed, mut incline) = (SPEED, INCLINE);
    loop {
        let steps = with_rules(samples, speed, incline);
        if steps.len() <= most || speed.held_ms > 3_600_000 {
            return steps.into_iter().take(most).map(Block::Step).collect();
        }
        (speed, incline) = (speed.coarser(), incline.coarser());
    }
}

fn with_rules(samples: &[Sample], speed_rules: Rules, incline_rules: Rules) -> Vec<Step> {
    let mut before = 0;
    let mut points: Vec<(Point, Option<i32>)> = Vec::with_capacity(samples.len());
    for sample in samples {
        let to_ms = u64::try_from(sample.time.as_millis())
            .unwrap_or(u64::MAX)
            .max(before);
        let point = Point {
            value: i32::from(sample.speed.centi_kmh()),
            from_ms: before,
            to_ms,
        };
        points.push((point, sample.incline.map(|i| i32::from(i.deci_percent()))));
        before = to_ms;
    }
    let moves = |(point, _): &(Point, Option<i32>)| point.value >= STANDING;
    let Some(first) = points.iter().position(moves) else {
        return Vec::new();
    };
    let last = points.iter().rposition(moves).unwrap_or(first);
    let points = points.get(first..=last).unwrap_or_default();
    let speeds: Vec<Point> = points.iter().map(|(point, _)| *point).collect();
    let mut pieces = cut(&speeds, speed_rules);
    if pieces.is_empty() {
        pieces.push(Piece {
            end: speeds.len(),
            value: mean(&speeds),
        });
    }

    let mut out: Vec<(u64, u64, i32, Option<i32>)> = Vec::new();
    let mut start = 0;
    for piece in pieces {
        let part = points.get(start..piece.end).unwrap_or_default();
        start = piece.end;
        if piece.value < STANDING {
            continue;
        }
        let speed = (piece.value + 5) / 10 * 10;
        // A sample without an incline keeps the one before.
        let mut known = part.iter().find_map(|(_, incline)| *incline);
        let inclines: Vec<Point> = part
            .iter()
            .filter_map(|(point, incline)| {
                known = incline.or(known);
                known.map(|value| Point { value, ..*point })
            })
            .collect();
        let mut cuts = cut(&inclines, incline_rules);
        match cuts.last_mut() {
            Some(last) => last.end = part.len(),
            None => cuts.push(Piece {
                end: part.len(),
                value: median(&inclines),
            }),
        }
        let mut from = 0;
        for one in cuts {
            let part = part.get(from..one.end).unwrap_or_default();
            from = one.end;
            let (Some((first, _)), Some((last, _))) = (part.first(), part.last()) else {
                continue;
            };
            let incline = (!inclines.is_empty()).then_some(one.value);
            match out.last_mut() {
                // The same again, up to here.
                Some(before)
                    if before.1 == first.from_ms && (before.2, before.3) == (speed, incline) =>
                {
                    before.1 = last.to_ms;
                }
                _ => out.push((first.from_ms, last.to_ms, speed, incline)),
            }
        }
    }
    out.into_iter()
        .map(|(from, to, speed, incline)| {
            // Both ends to whole seconds, so that many steps add up to the time of the run.
            let secs = ((to + 500) / 1000).saturating_sub((from + 500) / 1000);
            let mut step = Step::new(
                StepKind::Work,
                StepEnd::Time(Duration::from_secs(secs.max(1))),
                Target::Speed(Speed::from_centi_kmh(u16::try_from(speed).unwrap_or(0))),
            );
            step.incline = incline
                .and_then(|value| i16::try_from(value).ok())
                .map(Incline::from_deci_percent);
            step
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use fennecpace_core::units::Distance;

    use super::*;

    /// One sample a second: speed in 0.01 km/h and incline in 0.1 %.
    fn series(values: impl IntoIterator<Item = (u16, Option<i16>)>) -> Vec<Sample> {
        (1..)
            .zip(values)
            .map(|(second, (speed, incline))| Sample {
                time: Duration::from_secs(second),
                speed: Speed::from_centi_kmh(speed),
                incline: incline.map(Incline::from_deci_percent),
                distance: Distance::from_metres(0),
                heart_rate: None,
            })
            .collect()
    }

    /// The belt at each speed for that many seconds, 1 km/h per second between them.
    fn belt(parts: &[(u16, usize)]) -> Vec<Sample> {
        let mut speeds: Vec<u16> = Vec::new();
        for &(speed, seconds) in parts {
            for _ in 0..seconds {
                let now = speeds.last().copied().unwrap_or(0);
                speeds.push(speed.clamp(now.saturating_sub(100), now + 100));
            }
        }
        series(speeds.into_iter().map(|speed| (speed, None)))
    }

    /// Seconds, 0.01 km/h and 0.1 % of each step.
    fn found(samples: &[Sample], most: usize) -> Vec<(u64, u16, Option<i16>)> {
        steps(samples, most)
            .iter()
            .flat_map(|block| block.steps().into_iter().cloned().collect::<Vec<_>>())
            .map(|step| {
                let StepEnd::Time(time) = step.end else {
                    unreachable!("by time")
                };
                let Target::Speed(speed) = step.target else {
                    unreachable!("a speed")
                };
                let incline = step.incline.map(Incline::deci_percent);
                (time.as_secs(), speed.centi_kmh(), incline)
            })
            .collect()
    }

    #[test]
    fn held_speeds_are_steps_and_a_ramp_belongs_to_the_step_it_leads_to() {
        let run = belt(&[(800, 60), (1600, 40), (900, 180), (0, 20)]);
        assert_eq!(
            found(&run, 200),
            [(60, 800, None), (40, 1600, None), (180, 900, None)]
        );
    }

    #[test]
    fn a_short_stride_is_a_step_of_its_own() {
        // Ten seconds: eight on the way up, two at the top.
        let run = belt(&[(800, 60), (1600, 10), (800, 60)]);
        assert_eq!(
            found(&run, 200),
            [(60, 800, None), (10, 1600, None), (60, 800, None)]
        );
    }

    #[test]
    fn a_wavering_speed_is_one_step() {
        let run = series((0..600).map(|i| (1000 + [0, 10, 20, 10][i % 4], None)));
        assert_eq!(found(&run, 200), [(600, 1010, None)]);
        // Far apart, nothing is held: one step at the average.
        let run = series((0..600).map(|i| (1000 + [0, 60][i % 2], None)));
        assert_eq!(found(&run, 200), [(600, 1030, None)]);
    }

    #[test]
    fn a_change_of_the_incline_cuts_a_held_speed() {
        let run = series((0..120).map(|i| (1000, Some(if i < 60 { 10 } else { 50 }))));
        assert_eq!(
            found(&run, 200),
            [(60, 1000, Some(10)), (60, 1000, Some(50))]
        );
        // On its way up the deck belongs to the incline it leads to.
        let run = series((0..120).map(|i| (1000, Some(i.min(50)))));
        assert_eq!(found(&run, 200).last().map(|s| s.2), Some(Some(50)));
    }

    #[test]
    fn a_belt_that_stood_gives_no_step() {
        assert_eq!(found(&[], 200), []);
        let still = series((0..30).map(|_| (0, Some(0))));
        assert!(!moved(&still));
        assert_eq!(found(&still, 200), []);
        // Standing in the middle is left out.
        let run = belt(&[(800, 60), (0, 60), (800, 60)]);
        assert_eq!(found(&run, 200).len(), 2);
    }

    #[test]
    fn the_shortest_run_is_one_step() {
        let run = series([(560, None)]);
        assert!(moved(&run));
        assert_eq!(found(&run, 200), [(1, 560, None)]);
    }

    #[test]
    fn too_many_steps_are_joined_to_the_most_allowed() {
        let parts: Vec<(u16, usize)> = (0..300).map(|i| ([800, 1000][i % 2], 12)).collect();
        let run = belt(&parts);
        assert_eq!(found(&run, 300).len(), 300);
        let joined = found(&run, 200);
        assert!(!joined.is_empty() && joined.len() <= 200);
        assert!(joined.iter().map(|s| s.0).sum::<u64>() >= 3590);
    }
}
