//! Executing one command line: the safe layer, the raw layer, and the looking commands.

use std::io::Write as _;

use fennecpace_core::control::belt::{Input, Intent};
use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::session::{Characteristic, Event};
use fennecpace_ftms::transport::{Transport, TransportError};
use fennecpace_scan::names;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{
    ANSWER_TIMEOUT, CONTROL_POINT, End, Engine, Operator, Pending, Policy, Pumped, Source, WaitEnd,
    capabilities_json, incline_range, moves_belt, speed_range, success, timed,
};
use crate::command::{self, Command, HELP, RawCommand};
use crate::consent::{HEX_WORD, answer_matches};
use crate::num::{kmh, pct, secs};
use crate::raw::{self, RawLimits, RawPlan};
use fennecpace_scan::time::millis;

/// Whether the command loop goes on.
pub(super) enum Flow {
    Continue,
    Quit,
}

impl<T: Transport> Engine<T> {
    /// Reads and runs commands until one ends the session.
    pub(super) async fn commands(&mut self, ops: &mut Operator) -> End {
        loop {
            if let Some(end) = self.fatal.take() {
                return end;
            }
            let (line, source) = if let Some(line) = ops.pending.pop_front() {
                (line, "stdin")
            } else if let Some(script) = ops.script.as_mut() {
                match script.pop_front() {
                    Some(line) => {
                        self.say(&format!("> {line}"));
                        (line, "script")
                    }
                    None => return End::EndOfScript,
                }
            } else {
                // A prompt that cannot be shown changes nothing; the input is still read.
                let _ = write!(self.out, "> ").and_then(|()| self.out.flush());
                loop {
                    match self.pump(ops, None, true).await {
                        Pumped::Line(Some(line)) => break (line, "stdin"),
                        Pumped::Line(None) => return End::EndOfInput,
                        Pumped::Progress | Pumped::Deadline => {
                            if let Some(end) = self.fatal.take() {
                                return end;
                            }
                        }
                    }
                }
            };
            if let Flow::Quit = self.execute(ops, &line, source).await {
                return End::Quit;
            }
        }
    }

    /// Runs one line.
    pub(super) async fn execute(&mut self, ops: &mut Operator, line: &str, source: &str) -> Flow {
        // The line is logged as typed, cut to the parser's limit.
        let shown: String = line.chars().take(command::MAX_LINE_LEN).collect();
        self.log
            .record("command", json!({ "line": shown, "source": source }));
        let command = match command::parse(line) {
            Ok(c) => c,
            Err(e) => {
                self.log.record("command_error", json!({ "error": e }));
                self.say(&format!("error: {e}"));
                return Flow::Continue;
            }
        };
        if command.moves_belt() && self.capabilities.is_some_and(|c| !c.control_point) {
            self.refuse("no control point (data only): control commands are unavailable");
            return Flow::Continue;
        }
        match command {
            Command::Nothing => {}
            Command::Help => self.say(HELP.trim_end()),
            Command::Quit => return Flow::Quit,
            Command::Status => self.status(),
            Command::Caps => self.show_caps(),
            Command::Speed(v) => {
                self.intent(Intent::SetSpeed(Speed::from_centi_kmh(v)))
                    .await
            }
            Command::Incline(v) => {
                self.intent(Intent::SetIncline(Incline::from_deci_percent(v)))
                    .await;
            }
            Command::SpeedNudge { up, by } => self.nudge_speed(up, by).await,
            Command::InclineNudge { up, by } => self.nudge_incline(up, by).await,
            Command::Start => self.intent(Intent::Start).await,
            Command::Stop => self.intent(Intent::Stop).await,
            Command::StopNow => self.intent(Intent::StopNow).await,
            Command::Pause => self.intent(Intent::Pause).await,
            Command::RequestControl => self.intent(Intent::RequestControl).await,
            Command::CapSpeed(v) => self.lower_caps(Some(v), None).await,
            Command::CapIncline(v) => self.lower_caps(None, Some(v)).await,
            Command::Listen(tenths) => {
                self.listening = true;
                let until =
                    Instant::now() + std::time::Duration::from_millis(u64::from(tenths) * 100);
                // How the wait ended does not matter here: a fatal end is already set and seen
                // by the command loop, an interrupting line is queued for it.
                let _ = self.wait(ops, until, |_| false).await;
                self.listening = false;
            }
            Command::Wait(tenths) => {
                let until =
                    Instant::now() + std::time::Duration::from_millis(u64::from(tenths) * 100);
                // As for `listen`: a fatal end or an interrupting line is handled by the loop.
                let _ = self.wait(ops, until, |_| false).await;
            }
            Command::Mark(text) => {
                self.log.record("mark", json!({ "text": text }));
                self.say("marked");
            }
            Command::RampTest { from, to } => self.ramp_test(ops, from, to).await,
            Command::ResponseTest(n) => self.response_test(ops, n).await,
            Command::Raw(raw) => {
                // Every outcome is already logged and said by `raw`; the result code is only
                // needed by the experiments.
                let _ = self.raw(ops, &raw).await;
            }
        }
        Flow::Continue
    }

    fn refuse(&mut self, reason: &str) {
        self.log.record("refused", json!({ "reason": reason }));
        self.say(&format!("refused: {reason}"));
    }

    pub(super) async fn intent(&mut self, intent: Intent) {
        self.feed(Input::Intent(intent));
        self.flush().await;
    }

    fn measured_speed(&self) -> Option<u16> {
        self.last_data.and_then(|d| d.instantaneous_speed)
    }

    fn measured_incline(&self) -> Option<i16> {
        self.last_data
            .and_then(|d| d.inclination)
            .map(|i| i.inclination)
            .filter(|&i| i != fennecpace_ftms::codec::treadmill_data::SINT16_NOT_AVAILABLE)
    }

    async fn nudge_speed(&mut self, up: bool, by: u16) {
        let view = self.ctl.view();
        let base = view
            .speed_goal
            .or(view.speed)
            .map(Speed::centi_kmh)
            .or_else(|| self.measured_speed());
        let Some(base) = base else {
            self.refuse("no speed known yet to nudge from; use speed <km/h>");
            return;
        };
        let next = if up {
            base.saturating_add(by)
        } else {
            base.saturating_sub(by)
        };
        self.intent(Intent::SetSpeed(Speed::from_centi_kmh(next)))
            .await;
    }

    async fn nudge_incline(&mut self, up: bool, by: i16) {
        let view = self.ctl.view();
        let base = view
            .incline_goal
            .or(view.incline)
            .map(Incline::deci_percent)
            .or_else(|| self.measured_incline());
        let Some(base) = base else {
            self.refuse("no incline known yet to nudge from; use incline <%>");
            return;
        };
        let next = if up {
            base.saturating_add(by)
        } else {
            base.saturating_sub(by)
        };
        self.intent(Intent::SetIncline(Incline::from_deci_percent(next)))
            .await;
    }

    /// Lowers a session cap. Raising needs a restart with new flags.
    async fn lower_caps(&mut self, speed: Option<u16>, incline: Option<i16>) {
        let old_speed = self.caps.max_speed().centi_kmh();
        let old_incline = self.caps.max_incline().deci_percent();
        if let Some(v) = speed
            && v > old_speed
        {
            self.refuse(&format!(
                "the speed cap can only be lowered in a session ({} km/h now); restart with \
                 --max-speed to raise it",
                kmh(old_speed)
            ));
            return;
        }
        if let Some(v) = incline
            && v > old_incline
        {
            self.refuse(&format!(
                "the incline cap can only be lowered in a session ({} % now); restart with \
                 --max-incline to raise it",
                pct(old_incline)
            ));
            return;
        }
        let caps = UserCaps::new(
            Speed::from_centi_kmh(speed.unwrap_or(old_speed)),
            Incline::from_deci_percent(incline.unwrap_or(old_incline)),
        );
        self.caps = caps;
        self.log.record(
            "caps",
            json!({
                "max_speed_raw": caps.max_speed().centi_kmh(),
                "max_incline_raw": caps.max_incline().deci_percent(),
            }),
        );
        self.say(&format!(
            "caps now {} km/h, {} %",
            kmh(caps.max_speed().centi_kmh()),
            pct(caps.max_incline().deci_percent())
        ));
        self.intent(Intent::SetCaps(caps)).await;
    }

    // --- looking --------------------------------------------------------------------------

    fn status(&mut self) {
        let view = self.ctl.view();
        let machine = self.ctl.machine();
        let data_age_ms = millis(Instant::now().saturating_duration_since(self.last_data_at));
        let record = json!({
            "link_up": self.link_up,
            "session": format!("{:?}", self.ctl.session_state()),
            "control": format!("{:?}", self.ctl.control()),
            "mode": self.ctl.mode().map(|m| format!("{m:?}")),
            "gate": format!("{:?}", self.ctl.gate()),
            "raw_layer": self.raw.is_some(),
            "capabilities": self.capabilities.as_ref().map(capabilities_json),
            "measured": {
                "speed_raw": self.measured_speed(),
                "incline_raw": self.measured_incline(),
                "total_distance_m": self.last_data.and_then(|d| d.total_distance).map(|d| d.get()),
                "elapsed_time_s": self.last_data.and_then(|d| d.elapsed_time),
                "age_ms": self.last_data.map(|_| data_age_ms),
            },
            "motion": format!("{:?}", machine.motion()),
            "targets": {
                "speed_raw": view.speed.map(Speed::centi_kmh),
                "speed_goal_raw": view.speed_goal.map(Speed::centi_kmh),
                "incline_raw": view.incline.map(Incline::deci_percent),
                "incline_goal_raw": view.incline_goal.map(Incline::deci_percent),
            },
            "caps": {
                "max_speed_raw": self.caps.max_speed().centi_kmh(),
                "max_incline_raw": self.caps.max_incline().deci_percent(),
            },
            "belt_active": self.belt_active,
        });
        self.log.record("status", record);
        let opt_kmh = |v: Option<u16>| v.map_or_else(|| "-".to_owned(), kmh);
        let opt_pct = |v: Option<i16>| v.map_or_else(|| "-".to_owned(), pct);
        let lines = [
            format!(
                "link {} | session {:?} | control {:?} | mode {} | layer {}",
                if self.link_up { "up" } else { "DOWN" },
                self.ctl.session_state(),
                self.ctl.control(),
                self.ctl
                    .mode()
                    .map_or_else(|| "-".to_owned(), |m| format!("{m:?}")),
                if self.raw.is_some() {
                    "safe + raw"
                } else {
                    "safe"
                },
            ),
            self.machine_line(),
            format!(
                "measured: speed {} km/h, incline {} %, {} ({}); belt {:?}",
                opt_kmh(self.measured_speed()),
                opt_pct(self.measured_incline()),
                self.last_data
                    .and_then(|d| d.total_distance)
                    .map_or_else(|| "distance -".to_owned(), |d| format!("{} m", d.get())),
                if self.last_data.is_some() {
                    format!("{} s ago", secs(data_age_ms))
                } else {
                    "no data yet".to_owned()
                },
                machine.motion(),
            ),
            format!(
                "targets: speed {} km/h (going to {}), incline {} % (going to {})",
                opt_kmh(view.speed.map(Speed::centi_kmh)),
                opt_kmh(view.speed_goal.map(Speed::centi_kmh)),
                opt_pct(view.incline.map(Incline::deci_percent)),
                opt_pct(view.incline_goal.map(Incline::deci_percent)),
            ),
            format!(
                "caps: {} km/h, {} %; watchdog {} s",
                kmh(self.caps.max_speed().centi_kmh()),
                pct(self.caps.max_incline().deci_percent()),
                secs(millis(self.settings.watchdog)),
            ),
        ];
        for line in lines {
            self.say(&line);
        }
    }

    fn machine_line(&self) -> String {
        let Some(c) = self.capabilities else {
            return "machine: capabilities not known".to_owned();
        };
        let speed = speed_range(&c.speed_range).map_or_else(
            || "speed range unusable".to_owned(),
            |(min, max, inc)| format!("speed {}-{} step {} km/h", kmh(min), kmh(max), kmh(inc)),
        );
        let incline = incline_range(&c.inclination_range).map_or_else(
            || "incline range unusable".to_owned(),
            |(min, max, inc)| {
                let inc = i16::try_from(inc).map_or_else(|_| inc.to_string(), pct);
                format!("incline {}-{} step {inc} %", pct(min), pct(max))
            },
        );
        let targets = c.feature.map_or_else(
            || "feature unreadable".to_owned(),
            |f| {
                use fennecpace_ftms::codec::feature::TargetSettingFeatures as Tsf;
                format!(
                    "speed target {}, incline target {}",
                    if f.target_setting.contains(Tsf::SPEED) {
                        "yes"
                    } else {
                        "no"
                    },
                    if f.target_setting.contains(Tsf::INCLINATION) {
                        "yes"
                    } else {
                        "no"
                    },
                )
            },
        );
        format!(
            "machine: {targets}; {speed}; {incline}; control point {}",
            if c.control_point { "yes" } else { "no" }
        )
    }

    fn show_caps(&mut self) {
        let speed = match self.ctl.speed_bounds() {
            Ok(b) => format!(
                "speed writable {}-{} km/h",
                kmh(b.lowest().centi_kmh()),
                kmh(b.highest().centi_kmh())
            ),
            Err(u) => format!("speed not writable: {u:?}"),
        };
        let incline = match self.ctl.incline_bounds() {
            Ok(b) => format!(
                "incline writable {}-{} %",
                pct(b.lowest().deci_percent()),
                pct(b.highest().deci_percent())
            ),
            Err(u) => format!("incline not writable: {u:?}"),
        };
        let caps = format!(
            "session caps: {} km/h, {} % (start values {} km/h, {} %; lower with cap speed|incline)",
            kmh(self.caps.max_speed().centi_kmh()),
            pct(self.caps.max_incline().deci_percent()),
            kmh(self.settings.max_speed),
            pct(self.settings.max_incline),
        );
        self.log.record(
            "caps_shown",
            json!({ "caps": caps, "speed": speed, "incline": incline }),
        );
        let machine = self.machine_line();
        for line in [caps, machine, speed, incline] {
            self.say(&line);
        }
    }

    // --- the raw layer --------------------------------------------------------------------

    pub(super) fn raw_limits(&self) -> RawLimits {
        let c = self.capabilities;
        RawLimits {
            max_speed: self.caps.max_speed().centi_kmh(),
            max_incline: self.caps.max_incline().deci_percent(),
            speed_range: c
                .and_then(|c| speed_range(&c.speed_range))
                .map(|(min, max, _)| (min, max)),
            incline_range: c
                .and_then(|c| incline_range(&c.inclination_range))
                .map(|(min, max, _)| (min, max)),
        }
    }

    /// Whether the raw layer may write now, apart from the value checks.
    pub(super) fn raw_ready(&self) -> Result<(), String> {
        if self.raw.is_none() {
            return Err("the raw layer is off: restart with --raw".to_owned());
        }
        if !self.link_up {
            return Err("the link is down".to_owned());
        }
        if self.ctl.session_state() != fennecpace_ftms::session::SessionState::Ready {
            return Err("the connect sequence has not finished".to_owned());
        }
        if !self.capabilities.is_some_and(|c| c.control_point) {
            return Err("no control point with indications".to_owned());
        }
        let view = self.ctl.view();
        if self.in_flight.is_some() || view.speed_goal.is_some() || view.incline_goal.is_some() {
            return Err(
                "the belt controller has a command or ramp in progress; wait, or stop".to_owned(),
            );
        }
        Ok(())
    }

    /// A raw command from the operator: every check, the confirmation for unknown hex, the
    /// write. Returns the result code of the answer, if one arrived.
    pub(super) async fn raw(&mut self, ops: &mut Operator, command: &RawCommand) -> Option<u8> {
        if let Err(reason) = self.raw_ready() {
            self.raw_refused(command, &reason);
            return None;
        }
        let plan = match raw::plan(command, &self.raw_limits()) {
            Ok(p) => p,
            Err(reason) => {
                self.raw_refused(command, &reason);
                return None;
            }
        };
        if plan.needs_confirmation {
            self.say(&format!(
                "{} is not a known treadmill request ({}). Type {HEX_WORD} to write it, \
                 anything else cancels:",
                names::hex(&plan.bytes),
                plan.note.as_deref().unwrap_or("unknown"),
            ));
            let answer = self.answer(ops).await;
            let confirmed = answer
                .as_deref()
                .is_some_and(|a| answer_matches(a, HEX_WORD));
            self.log.record(
                "confirmation",
                json!({ "hex": names::hex(&plan.bytes), "confirmed": confirmed }),
            );
            if !confirmed {
                self.raw_refused(command, "not confirmed");
                return None;
            }
            // Something may have changed while waiting.
            if let Err(reason) = self.raw_ready() {
                self.raw_refused(command, &reason);
                return None;
            }
        }
        self.raw_send(ops, &plan).await
    }

    fn raw_refused(&mut self, command: &RawCommand, reason: &str) {
        self.log.record(
            "raw_refused",
            json!({ "command": format!("{command:?}"), "reason": reason }),
        );
        self.say(&format!("raw refused: {reason}"));
    }

    /// Waits for one typed answer line.
    async fn answer(&mut self, ops: &mut Operator) -> Option<String> {
        let until = Instant::now() + ANSWER_TIMEOUT;
        loop {
            if self.fatal.is_some() {
                return None;
            }
            match self.pump(ops, Some(until), true).await {
                Pumped::Line(Some(line)) => return Some(line),
                Pumped::Line(None) => {
                    self.set_fatal(End::EndOfInput);
                    return None;
                }
                Pumped::Deadline => return None,
                Pumped::Progress => {}
            }
        }
    }

    /// Writes a checked raw plan and waits for its answer.
    pub(super) async fn raw_send(&mut self, ops: &mut Operator, plan: &RawPlan) -> Option<u8> {
        let op = plan.bytes.first().copied().unwrap_or_default();
        self.log_write(Source::Raw, &plan.bytes, plan.note.as_deref());
        if moves_belt(&plan.bytes) {
            self.belt_active = true;
        }
        self.policy = Policy::RawBusy;
        let before = self.responses.len();
        let sent_at = Instant::now();
        self.in_flight = Some(Pending {
            source: Source::Raw,
            op,
            sent_at,
        });
        let written = timed(self.transport.write(CONTROL_POINT, &plan.bytes)).await;
        if let Err(e) = written {
            self.policy = Policy::Normal;
            self.in_flight = None;
            self.log.record(
                "write_error",
                json!({ "source": "raw", "hex": names::hex(&plan.bytes), "error": e.to_string() }),
            );
            self.say(&format!("raw write failed: {e}"));
            match e {
                TransportError::Disconnected => self.on_link_lost("raw write"),
                TransportError::Backend(_) => {
                    self.set_fatal(End::TransportError(format!("raw write: {e}")));
                }
                _ => {}
            }
            return None;
        }
        let until = sent_at + self.settings.response_timeout;
        let ended = self
            .wait(ops, until, |s| {
                s.responses
                    .get(before..)
                    .is_some_and(|new| new.iter().any(|r| r.source == Some(Source::Raw)))
            })
            .await;
        self.policy = Policy::Normal;
        let seen = self
            .responses
            .get(before..)
            .and_then(|new| new.iter().find(|r| r.source == Some(Source::Raw)))
            .copied();
        let Some(seen) = seen else {
            match ended {
                WaitEnd::Deadline => {
                    self.log.record(
                        "raw_timeout",
                        json!({ "hex": names::hex(&plan.bytes), "timeout_ms": millis(self.settings.response_timeout) }),
                    );
                    self.say(&format!(
                        "raw {}: no response within {} s",
                        names::hex(&plan.bytes),
                        secs(millis(self.settings.response_timeout))
                    ));
                }
                WaitEnd::Interrupted | WaitEnd::Fatal | WaitEnd::Done => {
                    // The wait was cut short before an answer: not silent, the log says so.
                    let reason = match ended {
                        WaitEnd::Interrupted => "interrupted",
                        WaitEnd::Fatal => "session ending",
                        _ => "no answer",
                    };
                    self.log.record(
                        "raw_unanswered",
                        json!({ "hex": names::hex(&plan.bytes), "reason": reason }),
                    );
                    self.say(&format!(
                        "raw {}: no answer ({reason})",
                        names::hex(&plan.bytes)
                    ));
                }
            }
            return None;
        };
        let result_name = fennecpace_ftms::codec::control_point::ResultCode::try_from(seen.result)
            .map_or("reserved", fennecpace_scan::decode::result_name);
        self.say(&format!(
            "raw {}: answer {result_name} (0x{:02x}) after {} ms",
            names::hex(&plan.bytes),
            seen.result,
            seen.latency_ms.unwrap_or_default()
        ));
        if success(seen.result)
            && let Some(request) = plan.request
        {
            self.sync_controller(request);
            self.flush().await;
        }
        Some(seen.result)
    }

    /// Tells the belt controller what an accepted raw request did. The machine does not report
    /// a change back to the client that made it (FTMS §4.17.1), so without this the controller
    /// would ramp from a stale target. Fed as the status event the machine would send for the
    /// same change made on its console, and logged as `controller_sync`.
    fn sync_controller(&mut self, request: Request) {
        let Some(status) = sync_status(request).map(|s| s.encode()) else {
            self.log.record(
                "controller_sync",
                json!({ "status_hex": Value::Null, "note": "raw Request Control: the belt controller keeps its own control state; use request-control for the safe layer" }),
            );
            return;
        };
        self.log.record(
            "controller_sync",
            json!({ "status_hex": names::hex(&status), "request": format!("{request:?}") }),
        );
        self.syncing = true;
        self.feed(Input::Session(Event::Notification {
            characteristic: Characteristic::Status,
            value: &status,
        }));
        self.syncing = false;
    }
}

/// The machine status that reports the change an accepted raw `request` made, or `None` for
/// Request Control (the belt controller keeps its own control state).
fn sync_status(request: Request) -> Option<Status> {
    match request {
        Request::SetTargetSpeed(v) => Some(Status::TargetSpeedChanged(v)),
        Request::SetTargetInclination(v) => Some(Status::TargetInclineChanged(v)),
        Request::StartOrResume => Some(Status::StartedOrResumedByUser),
        Request::StopOrPause(kind) => Some(Status::StoppedOrPausedByUser(kind)),
        Request::Reset => Some(Status::Reset),
        Request::RequestControl => None,
    }
}

#[cfg(test)]
mod tests {
    use fennecpace_ftms::codec::control_point::StopKind;

    use super::*;

    /// The status bytes as they were built by hand before the codec was used; kept as the
    /// reference the codec output must match byte for byte.
    fn hand_built(request: Request) -> Option<Vec<u8>> {
        match request {
            Request::SetTargetSpeed(v) => {
                let [lo, hi] = v.to_le_bytes();
                Some(vec![0x05, lo, hi])
            }
            Request::SetTargetInclination(v) => {
                let [lo, hi] = v.to_le_bytes();
                Some(vec![0x06, lo, hi])
            }
            Request::StartOrResume => Some(vec![0x04]),
            Request::StopOrPause(kind) => Some(vec![0x02, u8::from(kind)]),
            Request::Reset => Some(vec![0x01]),
            Request::RequestControl => None,
        }
    }

    #[test]
    fn sync_status_bytes_match_the_hand_built_bytes_for_every_request() {
        let requests = [
            Request::SetTargetSpeed(0),
            Request::SetTargetSpeed(300),
            Request::SetTargetSpeed(u16::MAX),
            Request::SetTargetInclination(i16::MIN),
            Request::SetTargetInclination(-25),
            Request::SetTargetInclination(0),
            Request::SetTargetInclination(i16::MAX),
            Request::StartOrResume,
            Request::StopOrPause(StopKind::Stop),
            Request::StopOrPause(StopKind::Pause),
            Request::Reset,
            Request::RequestControl,
        ];
        for request in requests {
            assert_eq!(
                sync_status(request).map(|s| s.encode()),
                hand_built(request),
                "{request:?}"
            );
        }
    }
}
