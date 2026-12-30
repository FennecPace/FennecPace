//! A route on the ground: where it goes, how high it is, and the incline a treadmill runs it at.
//!
//! A [`Step`](super::model::Step) with a route is run over the route's distance and takes its
//! incline from the hills. The route is made once from a recorded track ([`Route::from_track`])
//! and then holds evenly spaced points only, at most [`MAX_POINTS`].
//!
//! # From heights to inclines
//!
//! Recorded heights jump by metres between points, which would send the deck up and down without
//! a hill. So the heights are averaged over [`SMOOTH_M`] to either side first (towards an end of
//! the route, where one side is missing, along the line that fits them best, so a climb keeps
//! its incline up to the end and across the border of two pieces), and the incline is worked out for stretches of [`STRETCH_M`], rounded to 0.5 %. Neighbouring stretches of the
//! same incline are one [`Slope`]. An incline outside [`MIN_INCLINE`] to [`MAX_INCLINE`] is held
//! at that bound; the limits of the user and of the machine are applied by the belt controller,
//! as for every step.
//!
//! How fast a recorded track was run is not part of the route: see [`Timing`].

use std::f64::consts::PI;
use std::fmt;

use crate::units::{Distance, Incline};

mod timing;

pub use timing::Timing;

/// Most points a route holds.
pub const MAX_POINTS: usize = 2001;

/// Shortest route, metres: shorter than one stretch says nothing about hills.
pub const MIN_LENGTH_M: u32 = 100;

/// Longest route, metres: as the longest step.
pub const MAX_LENGTH_M: u32 = 1_000_000;

/// Closest spacing of a route's points, metres.
const MIN_SPACING_M: f64 = 10.0;

/// Heights are averaged over this many metres to either side.
pub const SMOOTH_M: u32 = 50;

/// Length of the stretches an incline is worked out for, metres.
pub const STRETCH_M: u32 = 100;

/// Steepest descent, 0.1 %.
pub const MIN_INCLINE: i16 = -300;

/// Steepest climb, 0.1 %.
pub const MAX_INCLINE: i16 = 400;

/// Inclines are rounded to this, 0.1 %.
const INCLINE_GRID: f64 = 5.0;

/// Heights accepted, 0.1 m: from the lowest shore to above the highest mountain.
const HEIGHT_BOUNDS_DM: (i32, i32) = (-10_000, 100_000);

/// Highest latitude a map in the usual projection shows, 0.00001 degree.
const MAX_LAT_E5: i32 = 8_505_112;
const MAX_LON_E5: i32 = 18_000_000;

/// One point of a recorded track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackPoint {
    /// Latitude, degrees.
    pub lat: f64,
    /// Longitude, degrees.
    pub lon: f64,
    /// Height, metres, if recorded.
    pub height: Option<f64>,
    /// The recording was interrupted before this point: the way to it does not count.
    pub gap: bool,
    /// When it was recorded, milliseconds since any fixed moment, if known.
    pub time_ms: Option<i64>,
}

/// One point of a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutePoint {
    /// Latitude, 0.00001 degree (about a metre).
    pub lat_e5: i32,
    /// Longitude, 0.00001 degree.
    pub lon_e5: i32,
    /// Distance from the start, metres.
    pub metres: u32,
    /// Height, 0.1 m; 0 on a route without heights.
    pub height_dm: i32,
}

/// A stretch of one incline, up to the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slope {
    /// Where it begins, metres from the start.
    pub from: u32,
    /// Its incline.
    pub incline: Incline,
}

/// Why a track or a stored route is not a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// Shorter than [`MIN_LENGTH_M`], or without any way at all.
    TooShort,
    /// Longer than [`MAX_LENGTH_M`].
    TooLong,
    /// A place or a height that is not on the map, or more points than [`MAX_POINTS`].
    Damaged,
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooShort => "the route is shorter than 100 m",
            Self::TooLong => "the route is longer than 1000 km",
            Self::Damaged => "the route is damaged",
        })
    }
}

impl std::error::Error for RouteError {}

/// A route. See the [module documentation](self).
#[derive(Clone, PartialEq, Eq)]
pub struct Route {
    points: Vec<RoutePoint>,
    heights: bool,
    slopes: Vec<Slope>,
}

impl fmt::Debug for Route {
    /// Never the places: a route usually starts at someone's home.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Route")
            .field("metres", &self.metres())
            .field("points", &self.points.len())
            .finish_non_exhaustive()
    }
}

/// Metres between two places, on a sphere.
fn way(a: (f64, f64), b: (f64, f64)) -> f64 {
    const RADIUS_M: f64 = 6_371_008.8;
    let rad = PI / 180.0;
    let (lat_a, lat_b) = (a.0 * rad, b.0 * rad);
    let lat = ((lat_b - lat_a) / 2.0).sin();
    let lon = ((b.1 - a.1) * rad / 2.0).sin();
    let h = lat * lat + lat_a.cos() * lat_b.cos() * lon * lon;
    2.0 * RADIUS_M * h.sqrt().min(1.0).asin()
}

/// `value` rounded into `low..=high`; `low` for anything that is not a number.
#[allow(
    clippy::cast_possible_truncation,
    reason = "clamped to the range of the result first"
)]
fn whole(value: f64, (low, high): (i32, i32)) -> i32 {
    if value.is_nan() {
        return low;
    }
    value.round().clamp(f64::from(low), f64::from(high)) as i32
}

fn unsigned(value: f64) -> u32 {
    whole(value, (0, i32::MAX)).unsigned_abs()
}

/// The value at `at` between the two ends `(place, value)`.
fn between(at: f64, a: (f64, f64), b: (f64, f64)) -> f64 {
    let span = b.0 - a.0;
    if span <= 0.0 {
        return b.1;
    }
    a.1 + (b.1 - a.1) * ((at - a.0) / span).clamp(0.0, 1.0)
}

/// The points of a track that were passed, each with its distance from the start.
fn passed(track: &[TrackPoint]) -> Vec<(f64, TrackPoint)> {
    let mut passed: Vec<(f64, TrackPoint)> = Vec::with_capacity(track.len());
    for point in track {
        let Some(&(so_far, last)) = passed.last() else {
            passed.push((0.0, *point));
            continue;
        };
        let step = way((last.lat, last.lon), (point.lat, point.lon));
        if point.gap {
            passed.push((so_far, *point));
        } else if step >= 1.0 {
            // Under a metre: standing still.
            passed.push((so_far + step, *point));
        }
    }
    passed
}

impl Route {
    /// The route of a recorded track. Heights that are missing here and there are filled in from
    /// the points around them; a track without any gives a flat route
    /// ([`Self::has_heights`] says so).
    ///
    /// # Errors
    ///
    /// The track is too short or too long, or a place is not on the map.
    pub fn from_track(track: &[TrackPoint]) -> Result<Self, RouteError> {
        let on_map = |p: &TrackPoint| {
            p.lat.abs() <= f64::from(MAX_LAT_E5) / 1e5 && p.lon.abs() <= f64::from(MAX_LON_E5) / 1e5
        };
        if !track.iter().all(on_map) {
            return Err(RouteError::Damaged);
        }
        let passed = passed(track);
        let total = passed.last().map_or(0.0, |p| p.0);
        if total < f64::from(MIN_LENGTH_M) {
            return Err(RouteError::TooShort);
        }
        if total > f64::from(MAX_LENGTH_M) {
            return Err(RouteError::TooLong);
        }
        let known: Vec<(f64, f64)> = passed
            .iter()
            .filter_map(|(at, p)| p.height.filter(|h| h.is_finite()).map(|h| (*at, h)))
            .collect();

        let spacing = MIN_SPACING_M.max(total / 2000.0);
        let count = unsigned((total / spacing).ceil()).min(2000);
        let mut points = Vec::with_capacity(MAX_POINTS);
        let (mut leg, mut climb) = (0, 0);
        for i in 0..=count {
            let at = (f64::from(i) * spacing).min(total);
            while leg + 2 < passed.len() && passed[leg + 1].0 < at {
                leg += 1;
            }
            while climb + 2 < known.len() && known[climb + 1].0 < at {
                climb += 1;
            }
            let (a, b) = (passed[leg], passed[(leg + 1).min(passed.len() - 1)]);
            let height = match (known.get(climb), known.get(climb + 1)) {
                (Some(a), Some(b)) => between(at, *a, *b),
                (Some(only), None) => only.1,
                _ => 0.0,
            };
            let point = RoutePoint {
                lat_e5: whole(
                    between(at, (a.0, a.1.lat), (b.0, b.1.lat)) * 1e5,
                    (-MAX_LAT_E5, MAX_LAT_E5),
                ),
                lon_e5: whole(
                    between(at, (a.0, a.1.lon), (b.0, b.1.lon)) * 1e5,
                    (-MAX_LON_E5, MAX_LON_E5),
                ),
                metres: unsigned(at),
                height_dm: whole(height * 10.0, HEIGHT_BOUNDS_DM),
            };
            if points
                .last()
                .is_none_or(|p: &RoutePoint| p.metres < point.metres)
            {
                points.push(point);
            }
        }
        Self::new(points, !known.is_empty())
    }

    /// A route of points already spaced out, in order.
    fn new(points: Vec<RoutePoint>, heights: bool) -> Result<Self, RouteError> {
        let sound = |p: &RoutePoint| {
            p.lat_e5.abs() <= MAX_LAT_E5
                && p.lon_e5.abs() <= MAX_LON_E5
                && (HEIGHT_BOUNDS_DM.0..=HEIGHT_BOUNDS_DM.1).contains(&p.height_dm)
        };
        if points.len() > MAX_POINTS
            || !points.iter().all(sound)
            || !points.windows(2).all(|w| w[0].metres < w[1].metres)
            || points.first().is_some_and(|p| p.metres != 0)
        {
            return Err(RouteError::Damaged);
        }
        match points.last().map_or(0, |p| p.metres) {
            0..MIN_LENGTH_M => return Err(RouteError::TooShort),
            MIN_LENGTH_M..=MAX_LENGTH_M => {}
            _ => return Err(RouteError::TooLong),
        }
        let slopes = if heights { slopes(&points) } else { Vec::new() };
        Ok(Self {
            points,
            heights,
            slopes,
        })
    }

    fn metres(&self) -> u32 {
        self.points.last().map_or(0, |p| p.metres)
    }

    /// Its length.
    #[must_use]
    pub fn length(&self) -> Distance {
        Distance::from_metres(self.metres())
    }

    /// Its points, in order.
    #[must_use]
    pub fn points(&self) -> &[RoutePoint] {
        &self.points
    }

    /// Whether the track had heights. Without them the route asks for no incline.
    #[must_use]
    pub const fn has_heights(&self) -> bool {
        self.heights
    }

    /// Its stretches of one incline, in order; empty without heights.
    #[must_use]
    pub fn slopes(&self) -> &[Slope] {
        &self.slopes
    }

    /// The incline `metres` from the start, the last one past the end; `None` without heights.
    #[must_use]
    pub fn incline_at(&self, metres: u32) -> Option<Incline> {
        let after = self.slopes.partition_point(|s| s.from <= metres);
        self.slopes.get(after.checked_sub(1)?).map(|s| s.incline)
    }

    /// The next change of incline after `metres`.
    #[must_use]
    pub fn next_slope(&self, metres: u32) -> Option<Slope> {
        let after = self.slopes.partition_point(|s| s.from <= metres);
        self.slopes.get(after).copied()
    }

    /// The steepest climb and the steepest descent, 0 where there is none.
    #[must_use]
    pub fn incline_range(&self) -> (Incline, Incline) {
        let of = |pick: fn(i16, i16) -> i16| {
            Incline::from_deci_percent(
                self.slopes
                    .iter()
                    .map(|s| s.incline.deci_percent())
                    .fold(0, pick),
            )
        };
        (of(i16::max), of(i16::min))
    }

    /// Metres climbed over the whole route, as the inclines have it.
    #[must_use]
    pub fn climb(&self) -> u32 {
        let ends = self
            .slopes
            .iter()
            .skip(1)
            .map(|s| s.from)
            .chain([self.metres()]);
        let deci: u64 = self
            .slopes
            .iter()
            .zip(ends)
            .map(|(s, end)| {
                let up = u64::from(s.incline.deci_percent().max(0).unsigned_abs());
                up * u64::from(end.saturating_sub(s.from))
            })
            .sum();
        u32::try_from(deci / 1000).unwrap_or(u32::MAX)
    }

    /// The points before and after the place `metres` from the start, the last one twice past
    /// the end.
    fn around(&self, metres: u32) -> Option<(&RoutePoint, &RoutePoint)> {
        let after = self.points.partition_point(|p| p.metres <= metres);
        let a = self.points.get(after.checked_sub(1)?)?;
        Some((a, self.points.get(after).unwrap_or(a)))
    }

    /// The place `metres` from the start, latitude and longitude in degrees; the end past it.
    #[must_use]
    pub fn place_at(&self, metres: u32) -> (f64, f64) {
        let degrees = |e5: i32| f64::from(e5) / 1e5;
        let Some((a, b)) = self.around(metres) else {
            return (0.0, 0.0);
        };
        let at = f64::from(metres);
        let (from, to) = (f64::from(a.metres), f64::from(b.metres));
        (
            between(at, (from, degrees(a.lat_e5)), (to, degrees(b.lat_e5))),
            between(at, (from, degrees(a.lon_e5)), (to, degrees(b.lon_e5))),
        )
    }

    /// The piece from `from` to `to`, metres from the start (the end past it), as a route of its
    /// own. Two pieces that meet share the point they meet at: see [`Self::leads_into`].
    ///
    /// # Errors
    ///
    /// The piece is too short.
    pub fn cut(&self, from: u32, to: u32) -> Result<Self, RouteError> {
        let to = to.min(self.metres());
        if to.saturating_sub(from) < MIN_LENGTH_M {
            return Err(RouteError::TooShort);
        }
        let end = |metres: u32| {
            let (a, b) = self.around(metres).ok_or(RouteError::Damaged)?;
            let at = |pick: fn(&RoutePoint) -> i32| {
                let (from, to) = (f64::from(a.metres), f64::from(b.metres));
                whole(
                    between(
                        f64::from(metres),
                        (from, f64::from(pick(a))),
                        (to, f64::from(pick(b))),
                    ),
                    (i32::MIN, i32::MAX),
                )
            };
            Ok(RoutePoint {
                lat_e5: at(|p| p.lat_e5),
                lon_e5: at(|p| p.lon_e5),
                metres,
                height_dm: at(|p| p.height_dm),
            })
        };
        let inside = self
            .points
            .iter()
            .filter(|p| from < p.metres && p.metres < to)
            .copied();
        let points = std::iter::once(end(from)?)
            .chain(inside)
            .chain([end(to)?])
            .map(|p| RoutePoint {
                metres: p.metres - from,
                ..p
            })
            .collect();
        Self::new(points, self.heights)
    }

    /// Whether `next` goes on where this route ends, so that both can be shown as one.
    #[must_use]
    pub fn leads_into(&self, next: &Self) -> bool {
        self.heights == next.heights
            && self
                .points
                .last()
                .zip(next.points.first())
                .is_some_and(|(a, b)| (a.lat_e5, a.lon_e5) == (b.lat_e5, b.lon_e5))
    }

    /// Routes run one after the other, as one to be shown. It has the inclines of its pieces.
    /// It is not to be stored: it may be longer than a route can be. Of very many points only
    /// some are kept.
    #[must_use]
    pub fn joined(pieces: &[&Self]) -> Self {
        let mut points = Vec::new();
        let mut slopes: Vec<Slope> = Vec::new();
        let mut before = 0_u32;
        let all: usize = pieces.iter().map(|p| p.points.len()).sum();
        let every = all.div_ceil(2 * MAX_POINTS).max(1);
        for (i, piece) in pieces.iter().enumerate() {
            let last = piece.points.len().saturating_sub(1);
            for (j, p) in piece.points.iter().enumerate() {
                // The first point is the last one of the piece before.
                if (j == 0 && i > 0) || (j % every != 0 && j != last) {
                    continue;
                }
                points.push(RoutePoint {
                    metres: before.saturating_add(p.metres),
                    ..*p
                });
            }
            for slope in &piece.slopes {
                if slopes.last().is_none_or(|s| s.incline != slope.incline) {
                    slopes.push(Slope {
                        from: before.saturating_add(slope.from),
                        incline: slope.incline,
                    });
                }
            }
            before = before.saturating_add(piece.metres());
        }
        Self {
            points,
            heights: pieces.iter().any(|p| p.heights),
            slopes,
        }
    }

    /// The route as one line of printable ASCII, for a file. Read back by [`Self::decode`].
    ///
    /// `h` or `-` (with or without heights), then for every point the change of latitude,
    /// longitude, distance and (with heights) height since the point before, each as a zigzag
    /// number in groups of five bits, low first, 32 added to every group but the last, 63 added
    /// to each.
    #[must_use]
    pub fn encode(&self) -> String {
        let mut out = String::with_capacity(self.points.len() * 8);
        out.push(if self.heights { 'h' } else { '-' });
        let mut before = [0_i64; 4];
        for p in &self.points {
            let now = [
                i64::from(p.lat_e5),
                i64::from(p.lon_e5),
                i64::from(p.metres),
                i64::from(p.height_dm),
            ];
            for (value, last) in now
                .iter()
                .zip(before)
                .take(if self.heights { 4 } else { 3 })
            {
                push_number(&mut out, value - last);
            }
            before = now;
        }
        out
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// It is not such a text, or not a route.
    pub fn decode(text: &str) -> Result<Self, RouteError> {
        let (heights, rest) = match text.as_bytes().split_first() {
            Some((b'h', rest)) => (true, rest),
            Some((b'-', rest)) => (false, rest),
            _ => return Err(RouteError::Damaged),
        };
        let width = if heights { 4 } else { 3 };
        let mut bytes = rest.iter().copied();
        let mut points = Vec::new();
        let mut now = [0_i64; 4];
        while bytes.len() > 0 {
            if points.len() >= MAX_POINTS {
                return Err(RouteError::Damaged);
            }
            for value in now.iter_mut().take(width) {
                let change = read_number(&mut bytes).ok_or(RouteError::Damaged)?;
                *value = value.checked_add(change).ok_or(RouteError::Damaged)?;
            }
            let small = |v: i64| i32::try_from(v).map_err(|_| RouteError::Damaged);
            points.push(RoutePoint {
                lat_e5: small(now[0])?,
                lon_e5: small(now[1])?,
                metres: u32::try_from(now[2]).map_err(|_| RouteError::Damaged)?,
                height_dm: small(now[3])?,
            });
        }
        Self::new(points, heights)
    }
}

fn push_number(out: &mut String, value: i64) {
    let mut rest = ((value << 1) ^ (value >> 63)).cast_unsigned();
    loop {
        let group = u8::try_from(rest & 31).unwrap_or(0);
        rest >>= 5;
        let more = if rest == 0 { 0 } else { 32 };
        out.push(char::from(group + more + 63));
        if rest == 0 {
            return;
        }
    }
}

fn read_number(bytes: &mut impl Iterator<Item = u8>) -> Option<i64> {
    let mut value = 0_u64;
    // Seven groups hold every number a route has.
    for shift in (0..35).step_by(5) {
        let group = bytes.next()?.checked_sub(63).filter(|g| *g < 64)?;
        value |= u64::from(group & 31) << shift;
        if group & 32 == 0 {
            return Some((value >> 1).cast_signed() ^ -(value & 1).cast_signed());
        }
    }
    None
}

/// The height at `p`, 0.1 m, on the straight line that fits those of `window` best: their mean
/// where the points lie evenly around `p`.
fn height_near(p: &RoutePoint, window: &[RoutePoint]) -> f64 {
    let (mut n, mut x, mut xx, mut y, mut xy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for q in window {
        let away = f64::from(q.metres) - f64::from(p.metres);
        let height = f64::from(q.height_dm);
        n += 1.0;
        x += away;
        xx += away * away;
        y += height;
        xy += away * height;
    }
    let spread = n * xx - x * x;
    if spread <= 0.0 {
        return f64::from(p.height_dm);
    }
    (xx * y - x * xy) / spread
}

/// The inclines of a route with heights.
fn slopes(points: &[RoutePoint]) -> Vec<Slope> {
    // The mean height around every point, over the window of points within `SMOOTH_M`.
    let mut smooth: Vec<(f64, f64)> = Vec::with_capacity(points.len());
    let (mut first, mut end) = (0, 0);
    for p in points {
        while end < points.len() && points[end].metres <= p.metres.saturating_add(SMOOTH_M) {
            end += 1;
        }
        while points[first].metres.saturating_add(SMOOTH_M) < p.metres {
            first += 1;
        }
        smooth.push((f64::from(p.metres), height_near(p, &points[first..end])));
    }
    let height_at = |metres: u32| {
        let at = f64::from(metres);
        let after = smooth.partition_point(|p| p.0 <= at);
        let a = smooth[after.saturating_sub(1)];
        between(at, a, *smooth.get(after).unwrap_or(&a))
    };

    let total = points.last().map_or(0, |p| p.metres);
    let mut out: Vec<Slope> = Vec::new();
    let mut from = 0;
    while from < total {
        // A rest of less than half a stretch belongs to the one before it.
        let to = if total - from < STRETCH_M + STRETCH_M / 2 {
            total
        } else {
            from + STRETCH_M
        };
        // 0.1 m over 1 m is 10 %, 100 in 0.1 %.
        let deci = (height_at(to) - height_at(from)) * 100.0 / f64::from(to - from);
        let on_grid = whole(
            (deci / INCLINE_GRID).round() * INCLINE_GRID,
            (MIN_INCLINE.into(), MAX_INCLINE.into()),
        );
        let incline = Incline::from_deci_percent(i16::try_from(on_grid).unwrap_or(0));
        if out.last().is_none_or(|s| s.incline != incline) {
            out.push(Slope { from, incline });
        }
        from = to;
    }
    out
}

#[cfg(test)]
mod tests;
