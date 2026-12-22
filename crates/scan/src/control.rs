//! The `--control` test. **Safety-critical: this moves a real belt.**
//!
//! What it writes to the Fitness Machine Control Point, in this order, and nothing else:
//!
//! 1. Request Control (`00`).
//! 2. Set Target Speed (`02 xx xx`): 3.00 km/h, lowered to the reported maximum and snapped down
//!    to the reported increment. Not sent if Supported Speed Range could not be decoded, or if the
//!    reported minimum is above 3.00 km/h (sending the minimum would run the belt faster than the
//!    user agreed to).
//! 3. Set Target Inclination (`03 xx xx`): 1.0 %, same rules with Supported Inclination Range.
//!
//! Guards:
//!
//! - [`run`] needs a [`ControlConsent`], which only [`ask_consent`] creates, and only after the
//!   user typed [`CONFIRMATION_WORD`] on a terminal. No flag creates one.
//! - Indications on the control point are enabled first; if that fails, nothing is written.
//! - One command at a time: the next write happens only after the response indication for the
//!   previous one arrived, or after the response timeout passed. A timeout is recorded, never
//!   retried. After a Request Control that is not answered with Success, nothing else is sent.
//! - Any write error, transport error, lost link or abort (Ctrl-C) stops the sequence at once.
//! - Never sent: Start or Resume, Stop or Pause, Reset, or any other op code. The tool cannot
//!   stop the belt; the console and the safety key do.

use std::io::{BufRead, Write};

use fennecpace_ble::GattTable;
use fennecpace_ftms::codec::control_point::{OpCode, Request, ResultCode};
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::transport::{Transport, TransportError};
use fennecpace_ftms::uuid::{FITNESS_MACHINE_CONTROL_POINT, expand};
use serde_json::json;
use tokio::time::Instant;

use crate::abort::Abort;
use crate::decode;
use crate::inspect::{InspectOptions, Phase, Recorder, Wake, pump};
use crate::names::hex;
use crate::report::{ControlResponse, ControlSection, ControlStep};
use crate::time::millis;

const CONTROL_POINT: u128 = expand(FITNESS_MACHINE_CONTROL_POINT);

/// The word the user must type to allow control point writes.
pub const CONFIRMATION_WORD: &str = "move-belt";

/// Probe speed, 3.00 km/h in 0.01 km/h.
pub const PROBE_SPEED: u16 = 300;

/// Probe inclination, 1.0 % in 0.1 %.
pub const PROBE_INCLINATION: i16 = 10;

/// The warning shown before asking for [`CONFIRMATION_WORD`].
pub const WARNING: &str = "\
WARNING: --control writes commands to the treadmill. The belt can move.

  * Someone must stand next to the treadmill for the whole test.
  * The safety key must be in, and within reach. Pull it to stop the belt.
  * Nobody on the belt unless they intend to be.

This tool sends only: Request Control, Set Target Speed (at most 3.00 km/h, inside the range
the machine reports) and Set Target Inclination (at most 1.0 %, inside the reported range).
It never sends Start, Stop, Pause or Reset, so it cannot stop the belt for you:
use the console or the safety key.
";

/// The refusal of `--control` without a terminal.
#[cfg(feature = "cli")]
const NOT_A_TERMINAL: &str =
    "--control needs an interactive terminal to type the confirmation; refusing";

/// Permission to write to the control point. Only [`ask_consent`] makes one.
#[derive(Debug)]
pub struct ControlConsent(());

impl ControlConsent {
    /// For tests inside this crate only.
    #[cfg(test)]
    pub(crate) const fn granted_for_test() -> Self {
        Self(())
    }
}

/// Why control was not allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentRefusal {
    /// Standard input is not a terminal, so nobody can have typed the word; with what the
    /// tool says then.
    NotATerminal(&'static str),
    /// The user typed something else, or nothing.
    Declined,
    /// Reading the answer failed.
    Io(String),
}

impl std::fmt::Display for ConsentRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotATerminal(text) => f.write_str(text),
            Self::Declined => f.write_str("confirmation not given; nothing was sent"),
            Self::Io(e) => write!(f, "could not read the confirmation: {e}"),
        }
    }
}

/// Shows [`WARNING`] and asks for [`CONFIRMATION_WORD`]. The answer must match exactly, apart
/// from the line ending.
///
/// # Errors
///
/// [`ConsentRefusal`] unless the word was typed on a terminal.
#[cfg(feature = "cli")]
pub fn ask_consent(
    stdin_is_terminal: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<ControlConsent, ConsentRefusal> {
    ask_word(
        stdin_is_terminal,
        input,
        output,
        WARNING,
        CONFIRMATION_WORD,
        NOT_A_TERMINAL,
    )
    .map(|()| ControlConsent(()))
}

/// The typed confirmation shared by the tools that move a belt: shows `warning`, asks for
/// `word` and reads one line. Nothing is shown or read when standard input is not a terminal.
/// The refusal then reads `not_a_terminal`. The answer must match exactly, apart from the line
/// ending (see [`answer_matches`]).
///
/// # Errors
///
/// [`ConsentRefusal`] unless `word` was typed on a terminal.
pub fn ask_word(
    stdin_is_terminal: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
    warning: &str,
    word: &str,
    not_a_terminal: &'static str,
) -> Result<(), ConsentRefusal> {
    if !stdin_is_terminal {
        return Err(ConsentRefusal::NotATerminal(not_a_terminal));
    }
    let io = |e: std::io::Error| ConsentRefusal::Io(e.to_string());
    write!(
        output,
        "{warning}\nType {word} and press Enter to continue, anything else cancels: "
    )
    .map_err(io)?;
    output.flush().map_err(io)?;
    let mut line = String::new();
    input.read_line(&mut line).map_err(io)?;
    if answer_matches(&line, word) {
        Ok(())
    } else {
        Err(ConsentRefusal::Declined)
    }
}

/// Whether a typed line is exactly `word`, apart from the line ending.
#[must_use]
pub fn answer_matches(line: &str, word: &str) -> bool {
    let answer = line.strip_suffix('\n').unwrap_or(line);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    answer == word
}

/// What to send for one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetPlan {
    /// Send this raw value. `rule` says how it was derived from the wanted value.
    Send {
        /// Value in wire units.
        value: i32,
        /// `"as_wanted"`, `"lowered_to_maximum"`, `"snapped_to_increment"` or
        /// `"lowered_to_maximum_and_snapped"`.
        rule: &'static str,
    },
    /// Do not send. Holds the reason.
    Skip(String),
}

/// Picks the value to send for `wanted` inside `(minimum, maximum, increment)`.
///
/// Never above `wanted` or `maximum`, never below `minimum`, and on the increment grid that
/// starts at `minimum`. Without a range, or with `minimum > wanted`, nothing is sent: the only
/// in-range value would be above what the user agreed to.
#[must_use]
pub fn plan_target(wanted: i32, range: Option<(i32, i32, i32)>) -> TargetPlan {
    let Some((minimum, maximum, increment)) = range else {
        return TargetPlan::Skip("supported range not available".to_owned());
    };
    if minimum > wanted {
        return TargetPlan::Skip(format!(
            "reported minimum {minimum} is above the probe value {wanted}"
        ));
    }
    // A decoded range has minimum <= maximum and increment > 0; guard anyway.
    if minimum > maximum || increment <= 0 {
        return TargetPlan::Skip("supported range is invalid".to_owned());
    }
    let lowered = wanted > maximum;
    let capped = wanted.min(maximum);
    let snapped_value = minimum + (capped - minimum) / increment * increment;
    let snapped = snapped_value != capped;
    let rule = match (lowered, snapped) {
        (false, false) => "as_wanted",
        (true, false) => "lowered_to_maximum",
        (false, true) => "snapped_to_increment",
        (true, true) => "lowered_to_maximum_and_snapped",
    };
    TargetPlan::Send {
        value: snapped_value,
        rule,
    }
}

/// [`plan_target`] for [`PROBE_SPEED`].
#[must_use]
pub fn plan_speed(range: Option<&SpeedRange>) -> TargetPlan {
    plan_target(
        i32::from(PROBE_SPEED),
        range.map(|r| {
            (
                i32::from(r.minimum()),
                i32::from(r.maximum()),
                i32::from(r.increment()),
            )
        }),
    )
}

/// [`plan_target`] for [`PROBE_INCLINATION`].
#[must_use]
pub fn plan_inclination(range: Option<&InclinationRange>) -> TargetPlan {
    plan_target(
        i32::from(PROBE_INCLINATION),
        range.map(|r| {
            (
                i32::from(r.minimum()),
                i32::from(r.maximum()),
                i32::from(r.increment()),
            )
        }),
    )
}

/// What one command got back, for the classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    /// Not sent.
    NotRun,
    /// Answered with this raw result code.
    Result(u8),
    /// An indication for this op code arrived but had no result code.
    Undecodable,
    /// No answer within the timeout.
    TimedOut,
    /// The write failed, the link dropped, or the run was aborted.
    Failed,
}

impl StepOutcome {
    /// Answered with Success.
    #[must_use]
    pub fn accepted(self) -> bool {
        self == Self::Result(u8::from(ResultCode::Success))
    }

    /// Answered with "Op Code not supported" or "Control not permitted" (the refusals that
    /// make a probe outcome B or C).
    #[must_use]
    pub fn refused(self) -> bool {
        self == Self::Result(u8::from(ResultCode::OpCodeNotSupported))
            || self == Self::Result(u8::from(ResultCode::ControlNotPermitted))
    }

    /// Text for the evidence list.
    #[must_use]
    pub fn describe(self) -> String {
        match self {
            Self::NotRun => "not sent".to_owned(),
            Self::Result(code) => {
                let name = ResultCode::try_from(code).map_or("reserved", decode::result_name);
                format!("result 0x{code:02x} {name}")
            }
            Self::Undecodable => "indication without result code".to_owned(),
            Self::TimedOut => "no response before the timeout".to_owned(),
            Self::Failed => "write failed, link lost or aborted".to_owned(),
        }
    }
}

/// The control test's results, for the classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlOutcome {
    /// The control point exists in the GATT table.
    pub control_point_present: bool,
    /// Indications on the control point were enabled.
    pub subscribed: bool,
    /// Request Control.
    pub request_control: StepOutcome,
    /// Set Target Speed.
    pub speed: StepOutcome,
    /// Set Target Inclination.
    pub inclination: StepOutcome,
}

enum Flow {
    Continue,
    Stop(String),
}

fn step(action: &'static str) -> ControlStep {
    ControlStep {
        action,
        sent: false,
        skipped_reason: None,
        request_hex: None,
        target: None,
        t_sent_ms: None,
        t_write_done_ms: None,
        error: None,
        response: None,
        timed_out: false,
        unmatched_indications: Vec::new(),
    }
}

/// Runs the control test. Returns the report section, the outcome, and whether the link was lost.
pub(crate) async fn run<T: Transport>(
    transport: &mut T,
    gatt: &GattTable,
    ranges: (Option<&SpeedRange>, Option<&InclinationRange>),
    options: &InspectOptions,
    abort: &mut Abort,
    recorder: &mut Recorder,
    _consent: ControlConsent,
) -> (ControlSection, ControlOutcome, bool) {
    let mut section = ControlSection {
        consent: "typed_confirmation",
        response_timeout_ms: millis(options.response_timeout),
        steps: Vec::new(),
        stopped_early: None,
    };
    let mut outcome = ControlOutcome {
        control_point_present: gatt.characteristic(CONTROL_POINT).is_some(),
        subscribed: false,
        request_control: StepOutcome::NotRun,
        speed: StepOutcome::NotRun,
        inclination: StepOutcome::NotRun,
    };
    let mut link_lost = false;
    if !outcome.control_point_present {
        section.stopped_early =
            Some("no control point (0x2ad9) in the GATT table; nothing sent".to_owned());
        return (section, outcome, link_lost);
    }
    if abort.is_set() {
        section.stopped_early = Some("interrupted before the control test".to_owned());
        return (section, outcome, link_lost);
    }

    let mut subscribe = step("subscribe_control_point");
    let result = transport.subscribe(CONTROL_POINT).await;
    subscribe.t_write_done_ms = Some(recorder.now_ms());
    if let Err(e) = result {
        link_lost = matches!(e, TransportError::Disconnected);
        subscribe.error = Some(e.to_string());
        section.steps.push(subscribe);
        section.stopped_early = Some(format!(
            "enabling control point indications failed: {e}; nothing sent"
        ));
        return (section, outcome, link_lost);
    }
    outcome.subscribed = true;
    section.steps.push(subscribe);

    // 1. Request Control.
    let (s, o, flow) = command(
        transport,
        "request_control",
        Request::RequestControl,
        None,
        options,
        abort,
        recorder,
        &mut link_lost,
    )
    .await;
    section.steps.push(s);
    outcome.request_control = o;
    if let Flow::Stop(reason) = flow {
        section.stopped_early = Some(reason);
        return (section, outcome, link_lost);
    }
    if !o.accepted() {
        section.stopped_early = Some(format!(
            "request control not granted ({}); no targets sent",
            o.describe()
        ));
        return (section, outcome, link_lost);
    }

    // 2. Set Target Speed.
    let speed_plan = plan_speed(ranges.0);
    let (s, o, flow) = target_command(
        transport,
        "set_target_speed",
        &speed_plan,
        |v| u16::try_from(v).ok().map(Request::SetTargetSpeed),
        json!({ "wanted_raw": PROBE_SPEED, "unit_raw": "0.01 km/h" }),
        options,
        abort,
        recorder,
        &mut link_lost,
    )
    .await;
    section.steps.push(s);
    outcome.speed = o;
    if let Flow::Stop(reason) = flow {
        section.stopped_early = Some(reason);
        return (section, outcome, link_lost);
    }

    // 3. Set Target Inclination.
    let incline_plan = plan_inclination(ranges.1);
    let (s, o, flow) = target_command(
        transport,
        "set_target_inclination",
        &incline_plan,
        |v| i16::try_from(v).ok().map(Request::SetTargetInclination),
        json!({ "wanted_raw": PROBE_INCLINATION, "unit_raw": "0.1 %" }),
        options,
        abort,
        recorder,
        &mut link_lost,
    )
    .await;
    section.steps.push(s);
    outcome.inclination = o;
    if let Flow::Stop(reason) = flow {
        section.stopped_early = Some(reason);
    }
    (section, outcome, link_lost)
}

#[expect(
    clippy::too_many_arguments,
    reason = "one call site per target, all state explicit"
)]
async fn target_command<T: Transport>(
    transport: &mut T,
    action: &'static str,
    plan: &TargetPlan,
    request: impl Fn(i32) -> Option<Request>,
    mut target: serde_json::Value,
    options: &InspectOptions,
    abort: &mut Abort,
    recorder: &mut Recorder,
    link_lost: &mut bool,
) -> (ControlStep, StepOutcome, Flow) {
    match plan {
        TargetPlan::Skip(reason) => {
            target["sent_raw"] = serde_json::Value::Null;
            target["rule"] = json!("skipped");
            let mut s = step(action);
            s.skipped_reason = Some(reason.clone());
            s.target = Some(target);
            (s, StepOutcome::NotRun, Flow::Continue)
        }
        TargetPlan::Send { value, rule } => {
            target["sent_raw"] = json!(value);
            target["rule"] = json!(rule);
            let Some(req) = request(*value) else {
                // Cannot happen for a value inside a decoded range; refuse rather than wrap.
                let mut s = step(action);
                s.skipped_reason = Some(format!("value {value} does not fit the field"));
                s.target = Some(target);
                return (s, StepOutcome::NotRun, Flow::Continue);
            };
            command(
                transport,
                action,
                req,
                Some(target),
                options,
                abort,
                recorder,
                link_lost,
            )
            .await
        }
    }
}

/// Writes one command and waits for its response or the timeout.
#[expect(
    clippy::too_many_arguments,
    reason = "all state explicit, private helper"
)]
async fn command<T: Transport>(
    transport: &mut T,
    action: &'static str,
    request: Request,
    target: Option<serde_json::Value>,
    options: &InspectOptions,
    abort: &mut Abort,
    recorder: &mut Recorder,
    link_lost: &mut bool,
) -> (ControlStep, StepOutcome, Flow) {
    let mut s = step(action);
    s.target = target;
    if abort.is_set() {
        s.skipped_reason = Some("interrupted".to_owned());
        return (
            s,
            StepOutcome::NotRun,
            Flow::Stop("interrupted (Ctrl-C)".to_owned()),
        );
    }
    let bytes = request.encode();
    let op = u8::from(request.op_code());
    s.request_hex = Some(hex(&bytes));
    let sent_at = recorder.now_ms();
    s.t_sent_ms = Some(sent_at);
    s.sent = true;
    let deadline = Instant::now() + options.response_timeout;
    let written = transport.write(CONTROL_POINT, &bytes).await;
    s.t_write_done_ms = Some(recorder.now_ms());
    if let Err(e) = written {
        *link_lost |= matches!(e, TransportError::Disconnected);
        s.error = Some(e.to_string());
        return (
            s,
            StepOutcome::Failed,
            Flow::Stop(format!("{action} write failed: {e}")),
        );
    }
    loop {
        match pump(transport, deadline, abort, recorder, Phase::Control, true).await {
            Wake::ControlPoint(value, t_ms) => {
                let ours = value.first() == Some(&u8::from(OpCode::ResponseCode))
                    && value.get(1) == Some(&op);
                if !ours {
                    s.unmatched_indications.push(hex(&value));
                    continue;
                }
                let decoded = decode::notification(CONTROL_POINT, &value);
                let code = value.get(2).copied();
                s.response = Some(ControlResponse {
                    t_ms,
                    latency_ms: t_ms.saturating_sub(sent_at),
                    raw_hex: hex(&value),
                    request_op_code: Some(format!("0x{op:02x}")),
                    result_code: code.map(|c| format!("0x{c:02x}")),
                    result: code
                        .and_then(|c| ResultCode::try_from(c).ok())
                        .map(decode::result_name),
                    decode_error: decoded.error,
                });
                let o = code.map_or(StepOutcome::Undecodable, StepOutcome::Result);
                return (s, o, Flow::Continue);
            }
            Wake::Deadline => {
                s.timed_out = true;
                let flow = if request == Request::RequestControl {
                    Flow::Stop("request control not answered before the timeout".to_owned())
                } else {
                    Flow::Continue
                };
                return (s, StepOutcome::TimedOut, flow);
            }
            Wake::Aborted => {
                return (
                    s,
                    StepOutcome::Failed,
                    Flow::Stop("interrupted (Ctrl-C) while waiting for a response".to_owned()),
                );
            }
            Wake::Disconnected => {
                *link_lost = true;
                s.error = Some(TransportError::Disconnected.to_string());
                return (
                    s,
                    StepOutcome::Failed,
                    Flow::Stop("link lost while waiting for a response".to_owned()),
                );
            }
            Wake::Failed(e) => {
                s.error = Some(e.clone());
                return (
                    s,
                    StepOutcome::Failed,
                    Flow::Stop(format!("notification error while waiting: {e}")),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn consent_prompt_and_refusals_read_exactly_as_before() {
        let mut out = Vec::new();
        let mut yes = Cursor::new("move-belt\n");
        assert!(ask_consent(true, &mut yes, &mut out).is_ok());
        assert_eq!(
            String::from_utf8_lossy(&out),
            format!(
                "{WARNING}\nType move-belt and press Enter to continue, anything else cancels: "
            )
        );
        assert_eq!(
            ConsentRefusal::NotATerminal(NOT_A_TERMINAL).to_string(),
            "--control needs an interactive terminal to type the confirmation; refusing"
        );
        assert_eq!(
            ConsentRefusal::Declined.to_string(),
            "confirmation not given; nothing was sent"
        );
        assert_eq!(
            ConsentRefusal::Io("closed".to_owned()).to_string(),
            "could not read the confirmation: closed"
        );
    }

    #[test]
    fn consent_needs_terminal_and_exact_word() {
        let mut out = Vec::new();
        let mut yes = Cursor::new(format!("{CONFIRMATION_WORD}\n"));
        assert_eq!(
            ask_consent(false, &mut yes, &mut out).err(),
            Some(ConsentRefusal::NotATerminal(NOT_A_TERMINAL))
        );
        assert!(out.is_empty(), "nothing asked without a terminal");
        let mut yes = Cursor::new(format!("{CONFIRMATION_WORD}\r\n"));
        assert!(ask_consent(true, &mut yes, &mut out).is_ok());
        assert!(String::from_utf8_lossy(&out).contains("safety key"));
        for wrong in [
            "",
            "\n",
            "y\n",
            "MOVE-BELT\n",
            " move-belt\n",
            "move-belt \n",
        ] {
            let mut input = Cursor::new(wrong);
            assert_eq!(
                ask_consent(true, &mut input, &mut Vec::new()).err(),
                Some(ConsentRefusal::Declined),
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn plan_inside_range_is_unchanged() {
        assert_eq!(
            plan_target(300, Some((100, 2000, 10))),
            TargetPlan::Send {
                value: 300,
                rule: "as_wanted"
            }
        );
    }

    #[test]
    fn plan_above_maximum_is_lowered() {
        assert_eq!(
            plan_target(300, Some((50, 250, 10))),
            TargetPlan::Send {
                value: 250,
                rule: "lowered_to_maximum"
            }
        );
    }

    #[test]
    fn plan_snaps_down_to_increment_grid() {
        // Grid from 105 in steps of 20: 105, 125, ..., 285, 305. 300 snaps to 285.
        assert_eq!(
            plan_target(300, Some((105, 2000, 20))),
            TargetPlan::Send {
                value: 285,
                rule: "snapped_to_increment"
            }
        );
        // Maximum 290 off-grid: lowered to 290, then snapped to 285.
        assert_eq!(
            plan_target(300, Some((105, 290, 20))),
            TargetPlan::Send {
                value: 285,
                rule: "lowered_to_maximum_and_snapped"
            }
        );
    }

    #[test]
    fn plan_min_equal_max() {
        assert_eq!(
            plan_target(300, Some((200, 200, 10))),
            TargetPlan::Send {
                value: 200,
                rule: "lowered_to_maximum"
            }
        );
        assert_eq!(
            plan_target(300, Some((300, 300, 1))),
            TargetPlan::Send {
                value: 300,
                rule: "as_wanted"
            }
        );
        assert!(matches!(
            plan_target(300, Some((301, 301, 1))),
            TargetPlan::Skip(_)
        ));
    }

    #[test]
    fn plan_minimum_above_wanted_or_no_range_skips() {
        assert!(matches!(
            plan_target(300, Some((400, 2000, 10))),
            TargetPlan::Skip(_)
        ));
        assert!(matches!(plan_target(300, None), TargetPlan::Skip(_)));
        assert!(matches!(
            plan_target(300, Some((100, 2000, 0))),
            TargetPlan::Skip(_)
        ));
    }

    #[test]
    fn plan_extremes() {
        assert_eq!(
            plan_target(300, Some((0, i32::from(u16::MAX), 1))),
            TargetPlan::Send {
                value: 300,
                rule: "as_wanted"
            }
        );
        // Negative inclination range entirely below the probe value: lowered to its maximum.
        assert_eq!(
            plan_target(10, Some((-100, -20, 5))),
            TargetPlan::Send {
                value: -20,
                rule: "lowered_to_maximum"
            }
        );
        assert_eq!(
            plan_target(10, Some((i32::from(i16::MIN), i32::from(i16::MAX), 1))),
            TargetPlan::Send {
                value: 10,
                rule: "as_wanted"
            }
        );
    }

    #[test]
    fn outcome_reading() {
        assert!(StepOutcome::Result(0x01).accepted());
        assert!(StepOutcome::Result(0x02).refused());
        assert!(StepOutcome::Result(0x05).refused());
        assert!(!StepOutcome::Result(0x04).refused());
        assert!(!StepOutcome::TimedOut.accepted());
        assert_eq!(StepOutcome::Result(0x09).describe(), "result 0x09 reserved");
    }
}
