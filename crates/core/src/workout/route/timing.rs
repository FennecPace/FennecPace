//! How fast a recorded track was run.

use super::{TrackPoint, between, passed, unsigned};
use crate::units::Pace;

/// Slower than this, metres per second, is standing about, not running or walking.
const STANDING_M_S: f64 = 0.5;

/// The way between two points of a track that was run, not stood.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Leg {
    /// Metres from the start of the track.
    from: f64,
    to: f64,
    secs: f64,
}

/// The times of a recorded track by the distance covered, without its pauses: neither the time
/// nor the way of an interruption, or of a stretch slower than 0.5 m/s, counts.
#[derive(Debug, Clone, PartialEq)]
pub struct Timing {
    legs: Vec<Leg>,
}

impl Timing {
    /// The times of `track`; `None` if they say nothing about its pace: a point has none, they
    /// run backwards, or nothing of it was run.
    #[must_use]
    pub fn from_track(track: &[TrackPoint]) -> Option<Self> {
        let times: Vec<i64> = track.iter().map(|p| p.time_ms).collect::<Option<_>>()?;
        if !times.is_sorted() {
            return None;
        }
        let legs = passed(track)
            .windows(2)
            .filter_map(|pair| {
                let ((from, a), (to, b)) = (pair[0], pair[1]);
                let millis = b.time_ms?.checked_sub(a.time_ms?)?;
                let secs = f64::from(u32::try_from(millis).ok()?) / 1000.0;
                (to > from && to - from >= STANDING_M_S * secs).then_some(Leg { from, to, secs })
            })
            .collect();
        let timing = Self { legs };
        timing.pace(0, u32::MAX).is_some().then_some(timing)
    }

    /// The average pace between two distances from the start, metres; `None` if nothing in
    /// between was run.
    #[must_use]
    pub fn pace(&self, from: u32, to: u32) -> Option<Pace> {
        let (from, to) = (f64::from(from), f64::from(to));
        let first = self.legs.partition_point(|leg| leg.to <= from);
        let (mut metres, mut secs) = (0.0, 0.0);
        for leg in self.legs[first..].iter().take_while(|leg| leg.from < to) {
            let (low, high) = (leg.from.max(from), leg.to.min(to));
            let ends = ((leg.from, 0.0), (leg.to, leg.secs));
            metres += high - low;
            secs += between(high, ends.0, ends.1) - between(low, ends.0, ends.1);
        }
        if metres <= 0.0 || secs <= 0.0 {
            return None;
        }
        let per_km = unsigned(secs / metres * 1000.0).max(1);
        Some(Pace::from_secs_per_km(
            u16::try_from(per_km).unwrap_or(u16::MAX),
        ))
    }
}
