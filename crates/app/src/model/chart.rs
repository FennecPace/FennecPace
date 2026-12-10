//! The live run chart: measured speed, incline and heart rate over the run's active time, with
//! lap and step markers.
//!
//! A point closes once per [`Chart::interval`] of active time, starting at the first sample.
//! Speed and incline are the values at the moment the point closes (they are set-points, drawn
//! as steps). Heart rate is the **average** of every reading since the point before, so no reading
//! is skipped, whatever the interval.
//!
//! The series is bounded by [`MAX_CHART_POINTS`]: when a new point would not fit, neighbouring
//! points are merged in pairs (the first point stays on its own; heart rate is averaged, weighted
//! by the number of readings), the interval doubles, and the new point is added. So the series
//! always spans the whole run on an even grid, and the latest point is never more than one
//! interval old. Markers keep the last [`MAX_CHART_MARKERS`].
//!
//! Heart rate 0 on a point means "no reading", which the chart draws as a break in the curve
//! (never a line down to zero). A dropout of at most [`HR_BRIDGE`] (no reading in between) is
//! bridged: the points it left empty get values on a straight line between the readings on
//! either side. A longer dropout always shows as a break, even when it falls inside one coarse
//! point. A merge with an empty point gives an empty point, so merging never closes a break.
//!
//! [`Chart::points`] applies a light 1-2-1 smoothing to the heart rate within each stretch of
//! readings, which takes the 1 bpm jitter out of the curve. The run's true highest reading is
//! not taken from the chart: History and the stat tiles use the raw samples.
//!
//! Readings are `u8` in FTMS, so 255 bpm is the highest a machine can report; it is kept as is.
//!
//! [`monotone_tangents`] is the curve's interpolation (the run chart's `.slint` draws the same
//! formula), here so it can be tested.

use std::collections::VecDeque;
use std::time::Duration;

use super::view::{self, ChartMarkerKind, int, secs};

/// Most points kept.
pub const MAX_CHART_POINTS: usize = 300;
/// Most markers kept.
pub const MAX_CHART_MARKERS: usize = 200;
/// Sampling interval at the start of a run.
pub const FIRST_INTERVAL: Duration = Duration::from_secs(1);
/// Longest heart-rate dropout that is bridged; a longer one breaks the curve.
pub const HR_BRIDGE: Duration = Duration::from_secs(5);

/// One closed point: the view point plus the readings behind its heart rate.
#[derive(Debug, Clone, Copy)]
struct Slot {
    t_s: i32,
    speed: i32,
    incline: i32,
    /// Sum of the heart-rate readings (bpm), or the bridged value with `hr_count` 1.
    hr_sum: u64,
    /// Readings in the sum; 0 = no reading (a break).
    hr_count: u64,
    /// An empty point that marks a long dropout (readings were dropped to show it): never
    /// bridged.
    hard: bool,
}

impl Slot {
    fn hr(&self) -> Option<f64> {
        #[allow(clippy::cast_precision_loss)] // sums of u16 readings, far below 2^52
        (self.hr_count > 0).then(|| self.hr_sum as f64 / self.hr_count as f64)
    }

    /// `self` then `later`, as one point ending at `later`.
    fn merged(self, later: Self) -> Self {
        let gap = self.hr_count == 0 || later.hr_count == 0;
        Self {
            hr_sum: if gap { 0 } else { self.hr_sum + later.hr_sum },
            hr_count: if gap {
                0
            } else {
                self.hr_count + later.hr_count
            },
            hard: self.hard || later.hard,
            ..later
        }
    }
}

/// The point being collected.
#[derive(Debug, Clone, Copy, Default)]
struct Open {
    hr_sum: u64,
    hr_count: u64,
    /// A dropout longer than [`HR_BRIDGE`] ended in this point and no empty point shows it yet.
    force_break: bool,
    /// Longest dropout that ended in this point.
    dropout: Duration,
}

/// The chart of one run. See the [module documentation](self).
#[derive(Debug, Clone)]
pub struct Chart {
    slots: Vec<Slot>,
    /// `slots` as view points, smoothed; rebuilt when a point closes.
    view: Vec<view::ChartPoint>,
    open: Open,
    markers: VecDeque<view::ChartMarker>,
    interval: Duration,
    next_due: Duration,
    last_reading: Option<Duration>,
}

impl Default for Chart {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            view: Vec::new(),
            open: Open::default(),
            markers: VecDeque::new(),
            interval: FIRST_INTERVAL,
            next_due: Duration::ZERO,
            last_reading: None,
        }
    }
}

impl Chart {
    /// The active time reached `active`: adds the heart-rate reading (`None` or 0 = none) to the
    /// current point and closes the point if it is due.
    pub fn sample(&mut self, active: Duration, speed: i32, incline: i32, heart_rate: Option<u16>) {
        if let Some(bpm) = heart_rate.filter(|&b| b > 0) {
            if let Some(last) = self.last_reading {
                let dropout = active.saturating_sub(last);
                let shown =
                    self.open.hr_count == 0 && self.slots.last().is_some_and(|s| s.hr_count == 0);
                if dropout > HR_BRIDGE && !shown {
                    self.open.force_break = true;
                }
                self.open.dropout = self.open.dropout.max(dropout);
            }
            self.open.hr_sum += u64::from(bpm);
            self.open.hr_count += 1;
            self.last_reading = Some(active);
        }
        if active < self.next_due {
            return;
        }
        if self.slots.len() >= MAX_CHART_POINTS {
            self.halve();
        }
        let open = std::mem::take(&mut self.open);
        let reading = open.hr_count > 0 && !open.force_break;
        let slot = Slot {
            t_s: secs(active),
            speed,
            incline,
            hr_sum: if reading { open.hr_sum } else { 0 },
            hr_count: if reading { open.hr_count } else { 0 },
            hard: open.force_break,
        };
        if reading && open.dropout <= HR_BRIDGE {
            self.bridge(&slot);
        }
        self.slots.push(slot);
        self.rebuild();
        self.next_due = active.saturating_add(self.interval);
    }

    /// Fills the empty points before `next` (a reading after a short dropout) on a straight line
    /// from the reading before them.
    fn bridge(&mut self, next: &Slot) {
        let Some(from) = self.slots.iter().rposition(|s| s.hr_count > 0) else {
            return;
        };
        let (Some(a), Some(b)) = (self.slots[from].hr(), next.hr()) else {
            return;
        };
        if self.slots[from + 1..].iter().any(|s| s.hard) {
            return;
        }
        let t0 = f64::from(self.slots[from].t_s);
        let span = (f64::from(next.t_s) - t0).max(1.0);
        for slot in &mut self.slots[from + 1..] {
            let value = a + (b - a) * (f64::from(slot.t_s) - t0) / span;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 1..=u16::MAX
            {
                slot.hr_sum = value.round().max(1.0) as u64;
            }
            slot.hr_count = 1;
        }
    }

    /// Merges neighbouring points in pairs (the first stays alone) and doubles the interval. An
    /// odd point left over goes into the point being collected.
    fn halve(&mut self) {
        let mut merged = Vec::with_capacity(self.slots.len() / 2 + 1);
        merged.push(self.slots[0]);
        let rest = &self.slots[1..];
        let (pairs, leftover) = rest.as_chunks::<2>();
        for [first, second] in pairs {
            merged.push(first.merged(*second));
        }
        if let [left] = leftover {
            if left.hr_count == 0 {
                self.open.force_break |= self.open.hr_count > 0;
            } else {
                self.open.hr_sum += left.hr_sum;
                self.open.hr_count += left.hr_count;
            }
        }
        self.slots = merged;
        self.interval = self.interval.saturating_mul(2);
    }

    /// A marker at `active`.
    pub fn mark(&mut self, active: Duration, kind: ChartMarkerKind, label: String) {
        if self.markers.len() >= MAX_CHART_MARKERS {
            self.markers.pop_front();
        }
        self.markers.push_back(view::ChartMarker {
            t_s: secs(active),
            kind,
            label,
        });
    }

    /// "Lap n" at the lap's end.
    pub fn lap(&mut self, active: Duration, number: i32) {
        self.mark(active, ChartMarkerKind::Lap, format!("Lap {number}"));
    }

    /// "Step n" (1-based) at the step's start.
    pub fn step(&mut self, active: Duration, index: u64) {
        let number = int(index).saturating_add(1);
        self.mark(active, ChartMarkerKind::Step, format!("Step {number}"));
    }

    /// The current sampling interval.
    #[must_use]
    pub const fn interval(&self) -> Duration {
        self.interval
    }

    /// The points, oldest first, heart rate lightly smoothed (1-2-1 within each stretch of
    /// readings; 0 = no reading).
    #[must_use]
    pub fn points(&self) -> &[view::ChartPoint] {
        &self.view
    }

    fn rebuild(&mut self) {
        let slots = &self.slots;
        let hr = |k: usize| slots.get(k).and_then(Slot::hr);
        self.view = (0..slots.len())
            .map(|i| {
                let s = slots[i];
                let heart_rate = hr(i).map_or(0, |mid| {
                    let before = i.checked_sub(1).and_then(hr);
                    let after = hr(i + 1);
                    let (sum, weight) = [before, after]
                        .into_iter()
                        .flatten()
                        .fold((2.0 * mid, 2.0), |(s, w), v| (s + v, w + 1.0));
                    #[allow(clippy::cast_possible_truncation)] // an average of u16 readings
                    let bpm = (sum / weight).round() as i64;
                    int(bpm.max(1))
                });
                view::ChartPoint {
                    t_s: s.t_s,
                    speed: s.speed,
                    incline: s.incline,
                    heart_rate,
                }
            })
            .collect();
    }

    /// Some point has a heart-rate reading.
    #[must_use]
    pub fn has_heart_rate(&self) -> bool {
        self.slots.iter().any(|s| s.hr_count > 0)
    }

    /// The markers, oldest first.
    #[must_use]
    pub fn markers(&self) -> Vec<view::ChartMarker> {
        self.markers.iter().cloned().collect()
    }
}

/// Tangents of a monotone cubic through `(xs[k], ys[k])` (Fritsch-Carlson, weighted form, as in
/// the run chart's `.slint`): 0 at a peak or a dip, at most twice the smaller neighbouring chord,
/// the chord at either end. With these, each cubic piece stays between its two end values.
/// `xs` must rise; a zero-width step counts as 0.01 wide.
#[must_use]
pub fn monotone_tangents(xs: &[f64], ys: &[f64]) -> Vec<f64> {
    let n = xs.len().min(ys.len());
    let width = |k: usize| (xs[k + 1] - xs[k]).max(0.01);
    let chord = |k: usize| (ys[k + 1] - ys[k]) / width(k);
    (0..n)
        .map(|k| match (k > 0, k + 1 < n) {
            (false, false) => 0.0,
            (false, true) => chord(k),
            (true, false) => chord(k - 1),
            (true, true) => {
                let (s0, s1, h0, h1) = (chord(k - 1), chord(k), width(k - 1), width(k));
                if s0 * s1 <= 0.0 {
                    0.0
                } else {
                    let p = (s0 * h1 + s1 * h0) / (h0 + h1);
                    2.0 * s0.signum() * s0.abs().min(s1.abs()).min(0.5 * p.abs())
                }
            }
        })
        .collect()
}

/// The cubic Hermite piece from `(x0, y0)` to `(x1, y1)` with tangents `m0`, `m1`, at `x`.
#[must_use]
pub fn hermite(x0: f64, y0: f64, m0: f64, x1: f64, y1: f64, m1: f64, x: f64) -> f64 {
    let h = x1 - x0;
    let t = (x - x0) / h;
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * y0
        + (t3 - 2.0 * t2 + t) * h * m0
        + (-2.0 * t3 + 3.0 * t2) * y1
        + (t3 - t2) * h * m1
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    /// Feeds `span` of active time in 100 ms ticks.
    fn run(chart: &mut Chart, span: Duration) -> Duration {
        let tick = Duration::from_millis(100);
        let mut t = Duration::ZERO;
        while t <= span {
            chart.sample(t, 1000, 10, None);
            assert!(chart.points().len() <= MAX_CHART_POINTS);
            t += tick;
        }
        t - tick
    }

    fn hr(chart: &Chart) -> Vec<i32> {
        chart.points().iter().map(|p| p.heart_rate).collect()
    }

    /// One reading per second from `from` s, `None` where `f` returns 0.
    fn feed(chart: &mut Chart, from: u64, to: u64, f: impl Fn(u64) -> u16) {
        for t in from..=to {
            chart.sample(S(t), 1000, 10, Some(f(t)));
        }
    }

    #[test]
    fn one_point_per_second_at_first() {
        let mut chart = Chart::default();
        run(&mut chart, S(10));
        let times: Vec<i32> = chart.points().iter().map(|p| p.t_s).collect();
        assert_eq!(times, (0..=10).collect::<Vec<_>>());
        assert_eq!(chart.interval(), FIRST_INTERVAL);
    }

    #[test]
    fn interval_doubles_when_the_series_is_full() {
        let mut chart = Chart::default();
        run(&mut chart, S(299));
        assert_eq!(chart.points().len(), MAX_CHART_POINTS);
        assert_eq!(chart.interval(), FIRST_INTERVAL);
        chart.sample(S(300), 1000, 10, None);
        assert_eq!(chart.points().len(), MAX_CHART_POINTS / 2 + 1);
        assert_eq!(chart.interval(), FIRST_INTERVAL * 2);
        let times: Vec<i32> = chart.points().iter().map(|p| p.t_s).take(3).collect();
        assert_eq!(times, [0, 2, 4], "an even grid");
    }

    #[test]
    fn ten_hours_stay_bounded_keep_the_first_point_and_the_latest_is_recent() {
        let mut chart = Chart::default();
        let end = run(&mut chart, S(10 * 3600));
        let points = chart.points();
        assert!(points.len() <= MAX_CHART_POINTS);
        assert_eq!(points[0].t_s, 0, "the first point is kept");
        let latest = points[points.len() - 1].t_s;
        let behind = secs(end) - latest;
        assert!(
            behind <= secs(chart.interval()),
            "latest point {latest} s, now {} s, interval {:?}",
            secs(end),
            chart.interval()
        );
        assert!(chart.interval() > FIRST_INTERVAL);
    }

    #[test]
    fn markers_keep_the_last_two_hundred() {
        let mut chart = Chart::default();
        for n in 1..=250 {
            chart.lap(S(n), int(n));
        }
        let markers = chart.markers();
        assert_eq!(markers.len(), MAX_CHART_MARKERS);
        assert_eq!(markers[0].label, "Lap 51");
        assert_eq!(markers[MAX_CHART_MARKERS - 1].label, "Lap 250");
        chart.step(S(300), 0);
        assert_eq!(
            chart.markers().last().map(|m| m.label.clone()),
            Some("Step 1".to_owned())
        );
    }

    #[test]
    fn no_reading_before_the_first_one_stays_empty() {
        let mut chart = Chart::default();
        chart.sample(S(0), 800, 0, None);
        chart.sample(S(1), 800, 0, Some(0));
        assert!(!chart.has_heart_rate(), "0 bpm is no reading");
        chart.sample(S(2), 800, 0, Some(120));
        assert_eq!(hr(&chart), [0, 0, 120], "leading points are not bridged");
        assert!(chart.has_heart_rate());
    }

    #[test]
    fn readings_are_averaged_per_point_not_picked() {
        let mut chart = Chart::default();
        let ms = Duration::from_millis;
        chart.sample(ms(0), 0, 0, Some(100));
        chart.sample(ms(300), 0, 0, Some(110));
        chart.sample(ms(600), 0, 0, Some(120));
        assert_eq!(chart.points().len(), 1, "the second point is not due yet");
        chart.sample(ms(1_000), 0, 0, Some(130));
        let slots: Vec<Option<f64>> = chart.slots.iter().map(Slot::hr).collect();
        assert_eq!(
            slots,
            [Some(100.0), Some(120.0)],
            "110, 120 and 130 averaged"
        );
    }

    #[test]
    fn halving_averages_heart_rate_weighted_by_readings() {
        let mut chart = Chart::default();
        feed(&mut chart, 0, 300, |t| if t % 2 == 0 { 100 } else { 110 });
        assert_eq!(chart.interval(), FIRST_INTERVAL * 2);
        // Each merged point holds one 100 and one 110: 105, never one picked value.
        let slots: Vec<f64> = chart.slots[1..150].iter().filter_map(Slot::hr).collect();
        assert!(slots.iter().all(|&v| (v - 105.0).abs() < 1e-9), "{slots:?}");
        assert!(hr(&chart)[2..151].iter().all(|&b| b == 105));
    }

    #[test]
    fn the_highest_reading_is_averaged_away_in_the_chart_only() {
        // A single 190 bpm spike in a 4 s point: the chart shows less, the readings keep it.
        let mut chart = Chart::default();
        feed(&mut chart, 0, 1200, |t| if t == 700 { 190 } else { 140 });
        let shown = hr(&chart).into_iter().max().unwrap_or_default();
        assert!(shown < 190 && shown > 140, "{shown}");
        assert!(chart.interval() >= FIRST_INTERVAL * 4);
    }

    #[test]
    fn a_dropout_of_five_seconds_is_bridged() {
        let mut chart = Chart::default();
        feed(&mut chart, 0, 10, |_| 120);
        for t in 11..15 {
            chart.sample(S(t), 1000, 10, None);
        }
        assert_eq!(hr(&chart)[11..], [0, 0, 0, 0], "open until a reading");
        feed(&mut chart, 15, 20, |_| 130);
        let bpm = hr(&chart);
        assert!(bpm.iter().all(|&b| b > 0), "{bpm:?}");
        assert!(
            bpm.windows(2).all(|w| w[0] <= w[1]),
            "a straight line up: {bpm:?}"
        );
    }

    #[test]
    fn a_dropout_of_six_seconds_breaks_the_curve() {
        let mut chart = Chart::default();
        feed(&mut chart, 0, 10, |_| 120);
        for t in 11..16 {
            chart.sample(S(t), 1000, 10, None);
        }
        feed(&mut chart, 16, 20, |_| 130);
        assert_eq!(hr(&chart)[11..16], [0, 0, 0, 0, 0]);
        assert_eq!(hr(&chart)[16], 130);
    }

    #[test]
    fn a_long_dropout_inside_one_coarse_point_still_breaks_the_curve() {
        let mut chart = Chart::default();
        feed(&mut chart, 0, 1300, |_| 140);
        assert_eq!(chart.interval(), FIRST_INTERVAL * 8);
        let before = chart.points().len();
        // 6 s without a reading, shorter than one point (8 s).
        for t in 1301..1307 {
            chart.sample(S(t), 1000, 10, None);
        }
        feed(&mut chart, 1307, 1340, |_| 140);
        let bpm = hr(&chart);
        assert!(bpm[before - 1..].contains(&0), "{:?}", &bpm[before - 1..]);
        assert_eq!(bpm.last(), Some(&140), "readings go on after the break");
    }

    #[test]
    fn merging_never_closes_a_break() {
        let mut chart = Chart::default();
        feed(&mut chart, 0, 100, |_| 120);
        for t in 101..=110 {
            chart.sample(S(t), 1000, 10, None);
        }
        feed(&mut chart, 111, 1300, |_| 120);
        assert!(chart.interval() >= FIRST_INTERVAL * 4);
        assert!(hr(&chart).contains(&0), "the 10 s dropout still shows");
    }

    #[test]
    fn a_single_reading_is_one_point() {
        let mut chart = Chart::default();
        chart.sample(S(0), 0, 0, None);
        chart.sample(S(1), 0, 0, Some(150));
        chart.sample(S(2), 0, 0, None);
        chart.sample(S(9), 0, 0, None);
        assert_eq!(
            hr(&chart),
            [0, 150, 0, 0],
            "a lone reading, not smoothed away"
        );
    }

    #[test]
    fn all_zero_readings_are_no_heart_rate() {
        let mut chart = Chart::default();
        feed(&mut chart, 0, 30, |_| 0);
        assert!(!chart.has_heart_rate());
        assert!(hr(&chart).iter().all(|&b| b == 0));
    }

    #[test]
    fn heart_rate_limits_are_kept_as_is() {
        let mut chart = Chart::default();
        feed(&mut chart, 0, 400, |_| 255);
        assert!(
            hr(&chart).iter().all(|&b| b == 255),
            "255 averages and smooths to 255"
        );
        let mut chart = Chart::default();
        feed(&mut chart, 0, 3, |_| 1);
        assert_eq!(hr(&chart), [1, 1, 1, 1]);
        let mut chart = Chart::default();
        chart.sample(S(0), 0, 0, Some(u16::MAX));
        assert_eq!(hr(&chart), [i32::from(u16::MAX)], "no overflow");
    }

    #[test]
    fn smoothing_takes_out_jitter_but_keeps_the_ends() {
        let mut chart = Chart::default();
        feed(&mut chart, 0, 6, |t| if t % 2 == 0 { 140 } else { 142 });
        assert_eq!(hr(&chart), [141, 141, 141, 141, 141, 141, 141]);
    }

    /// Every cubic piece stays between its two end values.
    fn assert_no_overshoot(xs: &[f64], ys: &[f64]) {
        let m = monotone_tangents(xs, ys);
        for k in 0..xs.len() - 1 {
            let (lo, hi) = (ys[k].min(ys[k + 1]), ys[k].max(ys[k + 1]));
            for step in 0..=50 {
                let x = xs[k] + (xs[k + 1] - xs[k]) * f64::from(step) / 50.0;
                let y = hermite(xs[k], ys[k], m[k], xs[k + 1], ys[k + 1], m[k + 1], x);
                assert!(
                    y >= lo - 1e-9 && y <= hi + 1e-9,
                    "piece {k} at {x}: {y} outside {lo}..{hi} ({xs:?} {ys:?})"
                );
            }
        }
    }

    #[test]
    fn monotone_interpolation_never_overshoots() {
        let cases: [(&[f64], &[f64]); 6] = [
            (
                &[0.0, 1.0, 2.0, 3.0, 4.0],
                &[100.0, 100.0, 180.0, 180.0, 100.0],
            ),
            (&[0.0, 1.0, 2.0, 3.0], &[90.0, 170.0, 171.0, 90.0]),
            (
                &[0.0, 1.0, 10.0, 11.0, 12.0],
                &[120.0, 160.0, 161.0, 100.0, 255.0],
            ),
            (&[0.0, 0.001, 1.0, 2.0], &[120.0, 140.0, 140.0, 120.0]),
            (
                &[0.0, 4.0, 8.0, 12.0, 16.0, 20.0],
                &[92.0, 141.0, 139.0, 168.0, 120.0, 121.0],
            ),
            (&[0.0, 1.0], &[1.0, 255.0]),
        ];
        for (xs, ys) in cases {
            assert_no_overshoot(xs, ys);
        }
    }

    #[test]
    fn tangents_are_flat_at_peaks_and_single_points() {
        let m = monotone_tangents(&[0.0, 1.0, 2.0], &[100.0, 150.0, 100.0]);
        assert_eq!(m[1], 0.0);
        assert_eq!(monotone_tangents(&[5.0], &[140.0]), [0.0]);
        assert!(monotone_tangents(&[], &[]).is_empty());
    }
}
