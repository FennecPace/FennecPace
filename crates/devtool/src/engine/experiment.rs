//! The measured experiments: `ramp-test` and `response-test`.
//!
//! Both use the raw layer when it is on (the request is written in one step, so the time is the
//! machine's own) and the safe layer otherwise (the time then includes the controller's ramp).
//! The method is part of every result record.

use std::time::Duration;

use fennecpace_core::control::belt::Intent;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_ftms::transport::Transport;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Engine, Operator, Source, WaitEnd, success};
use crate::command::RawCommand;
use crate::num::{kmh, pct, secs};
use crate::raw;
use fennecpace_scan::time::millis;

/// Longest wait for the belt to settle or reach a speed.
pub const LEG_TIMEOUT: Duration = Duration::from_secs(120);

/// Longest wait for one write of `response-test` to be answered and done.
pub const RESPONSE_WAIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    Speed,
    Incline,
}

impl<T: Transport> Engine<T> {
    fn method(&self) -> &'static str {
        if self.raw.is_some() {
            "raw_jump"
        } else {
            "safe_ramp"
        }
    }

    fn experiment_failed(&mut self, kind: &str, error: &str) {
        self.log
            .record("experiment", json!({ "kind": kind, "error": error }));
        self.say(&format!("{kind} aborted: {error}"));
    }

    /// The first speed sample since `since` within `tolerance` of `goal`.
    fn reached_at(&self, goal: u16, tolerance: u16, since: Instant) -> Option<Instant> {
        self.samples
            .iter()
            .find(|(at, v)| *at >= since && v.abs_diff(goal) <= tolerance)
            .map(|(at, _)| *at)
    }

    /// The controller is done and the last two samples since `since` are near `goal`.
    fn settled(&self, goal: u16, tolerance: u16, since: Instant) -> bool {
        if self.ctl.view().speed_goal.is_some() {
            return false;
        }
        let recent: Vec<u16> = self
            .samples
            .iter()
            .rev()
            .take_while(|(at, _)| *at >= since)
            .take(2)
            .map(|(_, v)| *v)
            .collect();
        recent.len() == 2 && recent.iter().all(|v| v.abs_diff(goal) <= tolerance)
    }

    pub(super) async fn ramp_test(&mut self, ops: &mut Operator, from: u16, to: u16) {
        match self.ramp_test_inner(ops, from, to).await {
            Ok(record) => {
                let time = |leg: &Value| {
                    leg["time_ms"]
                        .as_u64()
                        .map_or_else(|| "not reached".to_owned(), |t| format!("{} s", secs(t)))
                };
                let text = format!(
                    "ramp-test {} -> {} km/h ({}): there {}, back {}",
                    kmh(from),
                    kmh(to),
                    self.method(),
                    time(&record["there"]),
                    time(&record["back"]),
                );
                self.log.record("experiment", record);
                self.say(&text);
            }
            Err(e) => self.experiment_failed("ramp_test", &e),
        }
    }

    async fn ramp_test_inner(
        &mut self,
        ops: &mut Operator,
        from: u16,
        to: u16,
    ) -> Result<Value, String> {
        let bounds = self
            .ctl
            .speed_bounds()
            .map_err(|u| format!("speed cannot be written: {u:?}"))?;
        for v in [from, to] {
            let r = bounds.resolve(Speed::from_centi_kmh(v));
            if let Some(a) = r.adjustment {
                return Err(format!(
                    "{} km/h cannot be written as is: it would be {} km/h ({a:?}); pick speeds \
                     inside the caps, the machine range and its increment",
                    kmh(v),
                    kmh(r.target.centi_kmh())
                ));
            }
        }
        if !self.ctl.machine().belt_running() {
            return Err("the belt is not running: start it first".to_owned());
        }
        let raw = self.raw.is_some();
        let tolerance = bounds.limits().increment().get();
        self.say(&format!("ramp-test: settling at {} km/h", kmh(from)));
        let since = Instant::now();
        self.intent(Intent::SetSpeed(Speed::from_centi_kmh(from)))
            .await;
        match self
            .wait(ops, since + LEG_TIMEOUT, |s| {
                s.settled(from, tolerance, since)
            })
            .await
        {
            WaitEnd::Done => {}
            WaitEnd::Deadline => {
                return Err("the belt did not settle at the start speed".to_owned());
            }
            WaitEnd::Interrupted => return Err("interrupted".to_owned()),
            WaitEnd::Fatal => return Err("the session is ending".to_owned()),
        }
        self.say(&format!(
            "ramp-test: timing {} -> {} km/h",
            kmh(from),
            kmh(to)
        ));
        let there = self.leg(ops, raw, to, tolerance).await?;
        self.say(&format!(
            "ramp-test: timing {} -> {} km/h",
            kmh(to),
            kmh(from)
        ));
        let back = self.leg(ops, raw, from, tolerance).await?;
        Ok(json!({
            "kind": "ramp_test",
            "method": self.method(),
            "from_raw": from,
            "to_raw": to,
            "tolerance_raw": tolerance,
            "note": if raw {
                "target written in one step; the time is the machine's own acceleration"
            } else {
                "target ramped by the belt controller; the time includes its ramp"
            },
            "there": there,
            "back": back,
        }))
    }

    /// One timed change of speed: write, then wait for the first sample near the goal.
    async fn leg(
        &mut self,
        ops: &mut Operator,
        raw: bool,
        goal: u16,
        tolerance: u16,
    ) -> Result<Value, String> {
        let t0 = Instant::now();
        if raw {
            self.raw_ready()?;
            let plan = raw::plan(&RawCommand::Speed(goal), &self.raw_limits())?;
            match self.raw_send(ops, &plan).await {
                Some(r) if success(r) => {}
                Some(r) => return Err(format!("the machine answered 0x{r:02x}")),
                None => return Err("no answer to the speed request".to_owned()),
            }
        } else {
            self.intent(Intent::SetSpeed(Speed::from_centi_kmh(goal)))
                .await;
        }
        match self
            .wait(ops, t0 + LEG_TIMEOUT, |s| {
                s.reached_at(goal, tolerance, t0).is_some()
            })
            .await
        {
            WaitEnd::Done | WaitEnd::Deadline => {}
            WaitEnd::Interrupted => return Err("interrupted".to_owned()),
            WaitEnd::Fatal => return Err("the session is ending".to_owned()),
        }
        let reached = self.reached_at(goal, tolerance, t0);
        let samples: Vec<Value> = self
            .samples
            .iter()
            .filter(|(at, _)| *at >= t0 && reached.is_none_or(|r| *at <= r))
            .map(|(at, v)| json!({ "t_ms": millis(at.saturating_duration_since(t0)), "speed_raw": v }))
            .collect();
        Ok(json!({
            "goal_raw": goal,
            "reached": reached.is_some(),
            "time_ms": reached.map(|r| millis(r.saturating_duration_since(t0))),
            "samples": samples,
        }))
    }

    pub(super) async fn response_test(&mut self, ops: &mut Operator, n: u16) {
        match self.response_test_inner(ops, n).await {
            Ok(record) => {
                let text = format!(
                    "response-test ({}, {}): {} answered, latency min {} / mean {} / max {} ms",
                    record["axis"].as_str().unwrap_or_default(),
                    self.method(),
                    record["answered"],
                    record["min_ms"],
                    record["mean_ms"],
                    record["max_ms"],
                );
                self.log.record("experiment", record);
                self.say(&text);
            }
            Err(e) => self.experiment_failed("response_test", &e),
        }
    }

    /// The axis to test and its two values: the current target and one increment away.
    fn response_values(&self) -> Result<(Axis, i32, i32), String> {
        let view = self.ctl.view();
        if let (Ok(b), true, Some(target)) = (
            self.ctl.speed_bounds(),
            self.ctl.machine().belt_running(),
            view.speed,
        ) {
            let base = b.at_or_below(target.centi_kmh()).centi_kmh();
            let inc = b.limits().increment().get();
            let alt = if b.contains(base.saturating_add(inc)) {
                base.saturating_add(inc)
            } else if base >= inc && b.contains(base - inc) {
                base - inc
            } else {
                return Err("no second speed inside the caps".to_owned());
            };
            return Ok((Axis::Speed, i32::from(base), i32::from(alt)));
        }
        if let Ok(b) = self.ctl.incline_bounds() {
            let known = view
                .incline
                .map(Incline::deci_percent)
                .or_else(|| self.measured_incline_value())
                .ok_or("no incline known yet")?;
            let base = b
                .resolve(Incline::from_deci_percent(known))
                .target
                .deci_percent();
            let inc = i16::try_from(b.limits().increment().get())
                .map_err(|_| "incline increment too large".to_owned())?;
            let alt = if b.contains(base.saturating_add(inc)) {
                base.saturating_add(inc)
            } else if b.contains(base.saturating_sub(inc)) {
                base.saturating_sub(inc)
            } else {
                return Err("no second incline inside the caps".to_owned());
            };
            return Ok((Axis::Incline, i32::from(base), i32::from(alt)));
        }
        Err(
            "nothing to test: speed needs a running belt with a known target, and incline \
             cannot be written"
                .to_owned(),
        )
    }

    fn measured_incline_value(&self) -> Option<i16> {
        self.last_data
            .and_then(|d| d.inclination)
            .map(|i| i.inclination)
            .filter(|&i| i != fennecpace_ftms::codec::treadmill_data::SINT16_NOT_AVAILABLE)
    }

    /// Writes one value and waits for its answer. Returns `(answered with success, latency)`.
    async fn one_write(
        &mut self,
        ops: &mut Operator,
        axis: Axis,
        value: i32,
    ) -> Result<(bool, Option<u64>), String> {
        let before = self.responses.len();
        if self.raw.is_some() {
            self.raw_ready()?;
            let command = match axis {
                Axis::Speed => RawCommand::Speed(u16::try_from(value).map_err(|e| e.to_string())?),
                Axis::Incline => {
                    RawCommand::Incline(i16::try_from(value).map_err(|e| e.to_string())?)
                }
            };
            let plan = raw::plan(&command, &self.raw_limits())?;
            let result = self.raw_send(ops, &plan).await;
            let latency = self
                .responses
                .get(before..)
                .and_then(|new| new.iter().find(|r| r.source == Some(Source::Raw)))
                .and_then(|r| r.latency_ms);
            return Ok((result.is_some_and(success), latency));
        }
        let intent = match axis {
            Axis::Speed => Intent::SetSpeed(Speed::from_centi_kmh(
                u16::try_from(value).map_err(|e| e.to_string())?,
            )),
            Axis::Incline => Intent::SetIncline(Incline::from_deci_percent(
                i16::try_from(value).map_err(|e| e.to_string())?,
            )),
        };
        self.intent(intent).await;
        let answered = |s: &Self| {
            s.responses
                .get(before..)
                .and_then(|new| new.iter().find(|r| r.source == Some(Source::Controller)))
                .copied()
        };
        let ended = self
            .wait(ops, Instant::now() + RESPONSE_WAIT, |s| {
                let view = s.ctl.view();
                answered(s).is_some() && view.speed_goal.is_none() && view.incline_goal.is_none()
            })
            .await;
        match ended {
            WaitEnd::Interrupted => return Err("interrupted".to_owned()),
            WaitEnd::Fatal => return Err("the session is ending".to_owned()),
            WaitEnd::Done | WaitEnd::Deadline => {}
        }
        Ok(answered(self).map_or((false, None), |r| (success(r.result), r.latency_ms)))
    }

    async fn response_test_inner(&mut self, ops: &mut Operator, n: u16) -> Result<Value, String> {
        let (axis, base, alt) = self.response_values()?;
        let show = |v: i32| match axis {
            Axis::Speed => u16::try_from(v).map_or_else(|_| v.to_string(), kmh),
            Axis::Incline => i16::try_from(v).map_or_else(|_| v.to_string(), pct),
        };
        self.say(&format!(
            "response-test: {n} writes alternating {} and {}",
            show(alt),
            show(base)
        ));
        let mut values = Vec::new();
        let mut latencies = Vec::new();
        let mut failures = 0_u32;
        for i in 0..n {
            let value = if i.is_multiple_of(2) { alt } else { base };
            let (ok, latency) = self.one_write(ops, axis, value).await?;
            values.push(value);
            if let Some(l) = latency {
                latencies.push(l);
            }
            if !ok {
                failures += 1;
            }
        }
        if !n.is_multiple_of(2) {
            // Back to where it started; not counted.
            let _ = self.one_write(ops, axis, base).await?;
        }
        let answered = latencies.len();
        let sum: u64 = latencies.iter().sum();
        let mean = u64::try_from(answered)
            .ok()
            .filter(|&c| c > 0)
            .map(|c| sum / c);
        Ok(json!({
            "kind": "response_test",
            "method": self.method(),
            "axis": match axis { Axis::Speed => "speed", Axis::Incline => "incline" },
            "writes": n,
            "values_raw": values,
            "latencies_ms": latencies,
            "answered": answered,
            "failures": failures,
            "min_ms": latencies.iter().min(),
            "max_ms": latencies.iter().max(),
            "mean_ms": mean,
        }))
    }
}
