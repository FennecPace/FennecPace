//! Wording of the notices about commands: refusals, clamps and failures.

use std::fmt::Display;

use fennecpace_core::control::belt::{Adaptation, BeltCommand, Refusal, Unavailable};
use fennecpace_core::safety::caps::Adjustment;
use fennecpace_ftms::session::{CommandOutcome, NoControl};

use super::fields::{incline_label, speed_label};
use super::toasts::Axis;
use super::types::Units;

/// "1 workout", "3 workouts": a count and its noun, singular for one.
#[must_use]
pub fn counted<N: Display + PartialEq + From<u8>>(n: N, one: &str, many: &str) -> String {
    let noun = if n == N::from(1) { one } else { many };
    format!("{n} {noun}")
}

/// A notice for the command banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Title; empty for the UI default "Command not accepted".
    pub title: String,
    /// Text.
    pub message: String,
}

impl Notice {
    fn new(title: &str, message: String) -> Self {
        Self {
            title: title.to_owned(),
            message,
        }
    }
}

fn outcome(outcome: CommandOutcome) -> String {
    match outcome {
        CommandOutcome::Success => "it was accepted".to_owned(),
        CommandOutcome::OpCodeNotSupported => "the treadmill does not support it".to_owned(),
        CommandOutcome::InvalidParameter => {
            "the value is outside what the treadmill accepts".to_owned()
        }
        CommandOutcome::OperationFailed => {
            "the treadmill could not do it (is the safety key in?)".to_owned()
        }
        CommandOutcome::ControlNotPermitted => "FennecPace is not in control".to_owned(),
        CommandOutcome::UnknownResult(code) => format!("unknown answer 0x{code:02x}"),
        CommandOutcome::Timeout => "no answer in time".to_owned(),
        CommandOutcome::LinkLost => "the connection dropped".to_owned(),
        CommandOutcome::AttError(code) => format!("the write was rejected (ATT 0x{code:02x})"),
        CommandOutcome::WriteFailed => "the write failed".to_owned(),
        CommandOutcome::Superseded
        | CommandOutcome::Cancelled
        | CommandOutcome::ControlLost
        | CommandOutcome::Overtaken => "it was not sent".to_owned(),
    }
}

/// The notice for a command the machine did not confirm, or `None` for outcomes that are not
/// failures the user needs to see: replaced by a newer target, cancelled or overtaken by a stop,
/// or ended by a link loss (the link-lost banner says that). Speeds are given in `units`.
#[must_use]
pub fn command_failed(
    command: BeltCommand,
    result: CommandOutcome,
    units: Units,
) -> Option<Notice> {
    if matches!(
        result,
        CommandOutcome::Superseded
            | CommandOutcome::Cancelled
            | CommandOutcome::Overtaken
            | CommandOutcome::LinkLost
    ) {
        return None;
    }
    let what = match command {
        BeltCommand::Speed(v) => format!("Speed {}", speed_label(v, units)),
        BeltCommand::Incline(v) => format!("Incline {}", incline_label(v)),
        BeltCommand::Start => "Start".to_owned(),
        BeltCommand::Stop => "Stop".to_owned(),
        BeltCommand::Pause => "Pause".to_owned(),
        BeltCommand::RequestControl => "Request control".to_owned(),
        BeltCommand::Reset => "Reset".to_owned(),
    };
    Some(Notice::new(
        "",
        format!("{what} was not accepted: {}.", outcome(result)),
    ))
}

fn unavailable(axis: Axis, reason: Unavailable) -> Notice {
    let axis = axis.label();
    match reason {
        Unavailable::NotSupported => Notice::new(
            &format!("{axis} is set on the console"),
            format!(
                "This treadmill does not take {} targets from the app. Use the console; \
                 FennecPace follows it.",
                axis.to_lowercase()
            ),
        ),
        Unavailable::NoControl(NoControl::ControlPointAbsent) => Notice::new(
            "Data only",
            "This treadmill only reports data. Change speed and incline on the console.".to_owned(),
        ),
        Unavailable::NoControl(NoControl::Refused(_)) => Notice::new(
            "Not in control",
            "The treadmill refuses control, so nothing was sent. Use the console. After the run, \
             Check my treadmill on the Devices page can find out what this treadmill needs."
                .to_owned(),
        ),
        Unavailable::NoControl(_) => Notice::new(
            "Not in control",
            "FennecPace does not hold control of the treadmill. Ask for control on the Devices \
             page, or use the console."
                .to_owned(),
        ),
        Unavailable::NotConnected => Notice::new(
            "Not connected",
            "No treadmill is connected, so nothing was sent.".to_owned(),
        ),
        Unavailable::Range(error) => Notice::new(
            &format!("{axis} range unknown"),
            format!("The treadmill's range cannot be used ({error}), so nothing is sent."),
        ),
        Unavailable::CapBelowMachineMinimum => Notice::new(
            "Limit below the treadmill minimum",
            format!(
                "Your {} limit is below what the treadmill can do. Raise it in Settings.",
                axis.to_lowercase()
            ),
        ),
    }
}

/// The notice for an intent that led to no write, or `None` when another part of the screen
/// already says why (the reconnect sheet, the link-lost banner).
#[must_use]
pub fn refused(axis: Axis, reason: Refusal) -> Option<Notice> {
    match reason {
        // A reset is part of a control test, which says in its own rows what became of it.
        Refusal::Gate(_) | Refusal::NothingToConfirm | Refusal::NotStanding => None,
        Refusal::Axis(reason) => Some(unavailable(axis, reason)),
        Refusal::Stopping => Some(Notice::new(
            "Stopping",
            "The belt is being stopped; new targets are not sent.".to_owned(),
        )),
        Refusal::Session(error) => Some(Notice::new("", format!("Not sent: {error}."))),
    }
}

/// The notice for a request that will be sent as a different value, or `None` when it is only
/// snapped to the machine's increment. `asked` and `sent` are formatted in the display units
/// ([`speed_label`], [`incline_label`]).
#[must_use]
pub fn adjusted(asked: &str, sent: &str, adjustment: Option<Adjustment>) -> Option<Notice> {
    let why = match adjustment? {
        Adjustment::UserCap => "your limit",
        Adjustment::MachineMaximum => "the treadmill maximum",
        Adjustment::MachineMinimum => "the treadmill minimum",
        Adjustment::Increment => return None,
    };
    Some(Notice::new(
        "Target limited",
        format!("Asked for {asked}; {sent} is sent instead: {why}."),
    ))
}

/// The app cannot stop the belt.
#[must_use]
pub fn stop_on_console() -> Notice {
    Notice::new(
        "Stop on the console",
        "FennecPace cannot stop this treadmill. Press Stop on the console or pull the safety key."
            .to_owned(),
    )
}

/// The link is back and the run went on by itself. `faster` is the speed the belt now goes up to,
/// formatted in the display units ([`speed_label`]); `None` if it does not speed up.
#[must_use]
pub fn carried_on(faster: Option<&str>) -> Notice {
    Notice::new(
        "Treadmill connection is back",
        faster.map_or_else(
            || "The run goes on.".to_owned(),
            |speed| format!("The run goes on. Speeding up to {speed}."),
        ),
    )
}

/// What the belt controller worked around, for the report of a control test.
#[must_use]
pub const fn adapted(adaptation: &Adaptation) -> &'static str {
    match adaptation {
        Adaptation::EchoIgnored(_) => {
            "The treadmill announced the app's own target as a change; ignored."
        }
        Adaptation::Unanswered { .. } => {
            "The treadmill did not answer a command; the app went by the belt it reports."
        }
        Adaptation::AskedForControl { .. } => {
            "The treadmill refused a command; control was asked for again."
        }
        Adaptation::ControlForTarget => "Control was away and asked for again.",
        Adaptation::SpeedOnIncrement(_) => {
            "The treadmill refused an exact speed; it was rounded to the treadmill's step."
        }
        Adaptation::StartForTargets => {
            "The treadmill kept refusing speeds; Start was sent to the running belt."
        }
        Adaptation::StartForTargetsEnded(outcome) => {
            if outcome.is_success() {
                "It accepted that Start."
            } else {
                "It did not accept that Start."
            }
        }
        Adaptation::StartUnanswered => "The treadmill did not answer Start.",
        Adaptation::LowestSpeedAfterStart(_) => {
            "The belt stood after Start; the lowest speed was sent."
        }
        Adaptation::LowestSpeedToStart(_) => "The lowest speed was sent to start the belt.",
        Adaptation::ControlForRunningBelt => {
            "The belt runs now, so control was asked for once more."
        }
        Adaptation::LowestSpeedEnded(outcome) => {
            if outcome.is_success() {
                "It accepted that speed."
            } else {
                "It did not accept that speed."
            }
        }
    }
}

/// The app cannot start the belt.
#[must_use]
pub fn start_on_console() -> Notice {
    Notice::new(
        "Start on the console",
        "The treadmill did not take Start from FennecPace. Press Start on the treadmill."
            .to_owned(),
    )
}

/// Pause only holds the timer.
#[must_use]
pub fn pause_timer_only() -> Notice {
    Notice::new(
        "Pause holds the timer only",
        "This treadmill cannot be paused from the app, so the belt keeps moving. Slow down or \
         stop on the console."
            .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use fennecpace_core::units::{Incline, Speed};

    use super::*;

    #[test]
    fn failed_speed_reads_in_the_display_units() {
        let speed = BeltCommand::Speed(Speed::from_centi_kmh(1609));
        let message =
            |units| command_failed(speed, CommandOutcome::Timeout, units).map(|n| n.message);
        assert_eq!(
            message(Units::Metric).as_deref(),
            Some("Speed 16.1 km/h was not accepted: no answer in time.")
        );
        assert_eq!(
            message(Units::Imperial).as_deref(),
            Some("Speed 10.0 mph was not accepted: no answer in time.")
        );
    }

    #[test]
    fn failed_incline_keeps_one_decimal_only_when_it_has_one() {
        let message = |deci| {
            command_failed(
                BeltCommand::Incline(Incline::from_deci_percent(deci)),
                CommandOutcome::Timeout,
                Units::Imperial,
            )
            .map(|n| n.message)
        };
        assert_eq!(
            message(20).as_deref(),
            Some("Incline 2 % was not accepted: no answer in time.")
        );
        assert_eq!(
            message(25).as_deref(),
            Some("Incline 2.5 % was not accepted: no answer in time.")
        );
        assert_eq!(
            message(-5).as_deref(),
            Some("Incline −0.5 % was not accepted: no answer in time.")
        );
    }

    #[test]
    fn refusals_name_their_axis() {
        let notice = refused(Axis::Incline, Refusal::Axis(Unavailable::NotSupported));
        assert_eq!(
            notice.map(|n| n.title).as_deref(),
            Some("Incline is set on the console")
        );
        let notice = refused(Axis::Speed, Refusal::Axis(Unavailable::NotSupported));
        assert_eq!(
            notice.map(|n| n.message).as_deref(),
            Some(
                "This treadmill does not take speed targets from the app. Use the console; \
                 FennecPace follows it."
            )
        );
    }
}
