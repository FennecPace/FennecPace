//! The line commands, parsed into [`Command`]. Parsing has no side effects; nothing here checks
//! caps or machine ranges (the engine does, at the moment of sending).

use crate::num::{parse_incline, parse_speed, parse_tenths};

/// Longest accepted command line in bytes.
pub const MAX_LINE_LEN: usize = 256;

/// Longest `listen` or `wait`, in seconds.
pub const MAX_WAIT_SECS: u32 = 3600;

/// Most writes in one `response-test`.
pub const MAX_RESPONSE_TEST: u16 = 100;

/// Default nudge for `+` and `-`: 0.50 km/h.
pub const DEFAULT_SPEED_NUDGE: u16 = 50;

/// Default nudge for `i+` and `i-`: 0.5 %.
pub const DEFAULT_INCLINE_NUDGE: i16 = 5;

/// Longest raw hex write in octets: the payload of one write with the default ATT MTU of 23.
pub const MAX_HEX_LEN: usize = 20;

/// The command reference shown by `help`.
pub const HELP: &str = "\
Safe layer (through the belt controller: caps, machine range, increments, ramp):
  speed <km/h>          go to this speed (ramped; the belt must be running)
  incline <%>           go to this incline
  + [km/h]  - [km/h]    speed up or down, default 0.5 km/h
  i+ [%]    i- [%]      incline up or down, default 0.5 %
  start                 start or resume the belt
  stop                  stop (gentle: slows to walking pace first)
  stop now              stop without the gentle ramp
  pause                 pause
  request-control       ask the machine for control again
  cap speed <km/h>      lower the session speed cap (raising needs a restart)
  cap incline <%>       lower the session incline cap
Looking:
  status                capabilities, control, last measured values, targets
  caps                  session caps, machine ranges, what can be written
  listen <s>            print every Treadmill Data sample for s seconds
  wait <s>              wait s seconds (scripts)
  mark <text>           write a note into the log
Experiments:
  ramp-test <from> <to> time the belt from one speed to another and back
  response-test <n>     latency of n small alternating target writes
Raw layer (only with --raw; bypasses the ramp, never the caps):
  raw start | raw stop | raw pause | raw reset | raw request-control
  raw speed <km/h>      raw incline <%>      raw hex <octets, e.g. 02 2c 01>
Other:
  help                  this text
  quit                  stop the belt and exit (also Ctrl-C and end of input)
Lines starting with # are comments.
";

/// A raw control point request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawCommand {
    /// Start or Resume (`07`).
    Start,
    /// Stop (`08 01`).
    Stop,
    /// Pause (`08 02`).
    Pause,
    /// Reset (`01`).
    Reset,
    /// Request Control (`00`).
    RequestControl,
    /// Set Target Speed (`02`), 0.01 km/h.
    Speed(u16),
    /// Set Target Inclination (`03`), 0.1 %.
    Incline(i16),
    /// Arbitrary octets.
    Hex(Vec<u8>),
}

/// One parsed line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Empty line or comment.
    Nothing,
    /// `help`.
    Help,
    /// `quit` / `exit`.
    Quit,
    /// `status`.
    Status,
    /// `caps`.
    Caps,
    /// `speed`, 0.01 km/h.
    Speed(u16),
    /// `incline`, 0.1 %.
    Incline(i16),
    /// `+` / `-`, 0.01 km/h.
    SpeedNudge {
        /// Up or down.
        up: bool,
        /// Amount.
        by: u16,
    },
    /// `i+` / `i-`, 0.1 %.
    InclineNudge {
        /// Up or down.
        up: bool,
        /// Amount.
        by: i16,
    },
    /// `start`.
    Start,
    /// `stop`.
    Stop,
    /// `stop now`.
    StopNow,
    /// `pause`.
    Pause,
    /// `request-control`.
    RequestControl,
    /// `cap speed`, 0.01 km/h.
    CapSpeed(u16),
    /// `cap incline`, 0.1 %.
    CapIncline(i16),
    /// `listen`, 0.1 s.
    Listen(u32),
    /// `wait`, 0.1 s.
    Wait(u32),
    /// `mark`.
    Mark(String),
    /// `ramp-test`, 0.01 km/h.
    RampTest {
        /// Start speed.
        from: u16,
        /// Speed to time the belt to.
        to: u16,
    },
    /// `response-test`.
    ResponseTest(u16),
    /// `raw ...`.
    Raw(RawCommand),
}

impl Command {
    /// Whether the command can make the belt move or change, so it needs a control point.
    #[must_use]
    pub const fn moves_belt(&self) -> bool {
        matches!(
            self,
            Self::Speed(_)
                | Self::Incline(_)
                | Self::SpeedNudge { .. }
                | Self::InclineNudge { .. }
                | Self::Start
                | Self::RampTest { .. }
                | Self::ResponseTest(_)
                | Self::Raw(_)
        )
    }
}

fn no_more<'a>(words: &mut impl Iterator<Item = &'a str>, what: &str) -> Result<(), String> {
    match words.next() {
        None => Ok(()),
        Some(extra) => Err(format!("{what}: unexpected {extra:?}")),
    }
}

fn one<'a>(words: &mut impl Iterator<Item = &'a str>, what: &str) -> Result<&'a str, String> {
    let v = words
        .next()
        .ok_or_else(|| format!("{what} needs a value"))?;
    no_more(words, what)?;
    Ok(v)
}

fn hex(words: impl Iterator<Item = String>) -> Result<Vec<u8>, String> {
    let digits: String = words.collect::<Vec<_>>().concat();
    if digits.is_empty() {
        return Err("raw hex needs octets, e.g. raw hex 07".to_owned());
    }
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{digits:?} is not hex"));
    }
    if !digits.len().is_multiple_of(2) {
        return Err("raw hex needs whole octets (an even number of digits)".to_owned());
    }
    if digits.len() / 2 > MAX_HEX_LEN {
        return Err(format!("raw hex is limited to {MAX_HEX_LEN} octets"));
    }
    digits
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
                .ok_or_else(|| "invalid hex".to_owned())
        })
        .collect()
}

fn raw<'a>(mut words: impl Iterator<Item = &'a str>) -> Result<RawCommand, String> {
    let sub = words.next().ok_or(
        "raw needs a request: start, stop, pause, reset, request-control, speed, incline, hex",
    )?;
    let command = match sub {
        "start" => RawCommand::Start,
        "stop" => RawCommand::Stop,
        "pause" => RawCommand::Pause,
        "reset" => RawCommand::Reset,
        "request-control" => RawCommand::RequestControl,
        "speed" => {
            return Ok(RawCommand::Speed(parse_speed(one(
                &mut words,
                "raw speed",
            )?)?));
        }
        "incline" => {
            return Ok(RawCommand::Incline(parse_incline(one(
                &mut words,
                "raw incline",
            )?)?));
        }
        "hex" => {
            return Ok(RawCommand::Hex(hex(
                words.map(|w| w.trim_start_matches("0x").to_ascii_lowercase())
            )?));
        }
        other => return Err(format!("unknown raw request {other:?}")),
    };
    no_more(&mut words, sub)?;
    Ok(command)
}

/// Parses one line.
///
/// # Errors
///
/// A message for an unknown command, a missing, extra or invalid value, or a line over
/// [`MAX_LINE_LEN`].
pub fn parse(line: &str) -> Result<Command, String> {
    if line.len() > MAX_LINE_LEN {
        return Err(format!("line too long (at most {MAX_LINE_LEN} bytes)"));
    }
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return Ok(Command::Nothing);
    }
    let mut words = line.split_whitespace();
    let Some(head) = words.next() else {
        return Ok(Command::Nothing);
    };
    let nudge_speed = |words: &mut std::str::SplitWhitespace<'_>, what: &str| match words.next() {
        None => Ok(DEFAULT_SPEED_NUDGE),
        Some(v) => {
            no_more(words, what)?;
            parse_speed(v)
        }
    };
    let nudge_incline = |words: &mut std::str::SplitWhitespace<'_>, what: &str| match words.next() {
        None => Ok(DEFAULT_INCLINE_NUDGE),
        Some(v) => {
            no_more(words, what)?;
            let by = parse_incline(v)?;
            if by < 0 {
                return Err(format!("{what} takes a positive amount"));
            }
            Ok(by)
        }
    };
    let command = match head {
        "help" | "?" => Command::Help,
        "quit" | "exit" => Command::Quit,
        "status" => Command::Status,
        "caps" => Command::Caps,
        "speed" => Command::Speed(parse_speed(one(&mut words, "speed")?)?),
        "incline" => Command::Incline(parse_incline(one(&mut words, "incline")?)?),
        "+" => Command::SpeedNudge {
            up: true,
            by: nudge_speed(&mut words, "+")?,
        },
        "-" => Command::SpeedNudge {
            up: false,
            by: nudge_speed(&mut words, "-")?,
        },
        "i+" => Command::InclineNudge {
            up: true,
            by: nudge_incline(&mut words, "i+")?,
        },
        "i-" => Command::InclineNudge {
            up: false,
            by: nudge_incline(&mut words, "i-")?,
        },
        "start" => Command::Start,
        "stop" => match words.next() {
            None => Command::Stop,
            Some("now") => {
                no_more(&mut words, "stop now")?;
                Command::StopNow
            }
            Some(other) => return Err(format!("stop: unexpected {other:?}")),
        },
        "pause" => Command::Pause,
        "request-control" => Command::RequestControl,
        "cap" => match words.next() {
            Some("speed") => Command::CapSpeed(parse_speed(one(&mut words, "cap speed")?)?),
            Some("incline") => Command::CapIncline(parse_incline(one(&mut words, "cap incline")?)?),
            _ => return Err("cap needs speed <km/h> or incline <%>".to_owned()),
        },
        "listen" => Command::Listen(parse_tenths(one(&mut words, "listen")?, MAX_WAIT_SECS)?),
        "wait" => Command::Wait(parse_tenths(one(&mut words, "wait")?, MAX_WAIT_SECS)?),
        "mark" => {
            let text = line.get(head.len()..).unwrap_or_default().trim();
            if text.is_empty() {
                return Err("mark needs a text".to_owned());
            }
            Command::Mark(text.to_owned())
        }
        "ramp-test" => {
            let from = parse_speed(words.next().ok_or("ramp-test needs <from> <to>")?)?;
            let to = parse_speed(words.next().ok_or("ramp-test needs <from> <to>")?)?;
            no_more(&mut words, "ramp-test")?;
            if from == to {
                return Err("ramp-test needs two different speeds".to_owned());
            }
            Command::RampTest { from, to }
        }
        "response-test" => {
            let v = one(&mut words, "response-test")?;
            let n: u16 = v
                .parse()
                .map_err(|_| format!("response-test needs a count, got {v:?}"))?;
            if n == 0 || n > MAX_RESPONSE_TEST {
                return Err(format!(
                    "response-test count must be 1 to {MAX_RESPONSE_TEST}"
                ));
            }
            Command::ResponseTest(n)
        }
        "raw" => Command::Raw(raw(words)?),
        other => return Err(format!("unknown command {other:?}; try help")),
    };
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_comment_lines() {
        assert_eq!(parse(""), Ok(Command::Nothing));
        assert_eq!(parse("   \t "), Ok(Command::Nothing));
        assert_eq!(parse("# note"), Ok(Command::Nothing));
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse("fly").is_err());
        assert!(parse("speed").is_err());
        assert!(parse("speed fast").is_err());
        assert!(parse("speed 5 6").is_err());
        assert!(parse("\u{0}\u{7f}").is_err());
        assert!(parse("cap").is_err());
        assert!(parse("raw").is_err());
        assert!(parse("raw jump").is_err());
        assert!(parse("raw start now").is_err());
    }

    #[test]
    fn very_long_line_is_refused() {
        let long = format!("mark {}", "x".repeat(MAX_LINE_LEN));
        assert!(parse(&long).is_err());
        let fits = format!("mark {}", "x".repeat(MAX_LINE_LEN - 5));
        assert!(parse(&fits).is_ok());
    }

    #[test]
    fn speed_values_and_limits() {
        assert_eq!(parse("speed 5.5"), Ok(Command::Speed(550)));
        assert_eq!(parse("speed 0"), Ok(Command::Speed(0)));
        assert!(parse("speed -1").is_err());
        assert!(parse("speed NaN").is_err());
        assert!(parse("speed 1e9").is_err());
        assert!(parse("speed 99999999999").is_err());
        assert!(parse("speed 655.36").is_err());
        assert_eq!(parse("incline -2.5"), Ok(Command::Incline(-25)));
    }

    #[test]
    fn nudges() {
        assert_eq!(
            parse("+"),
            Ok(Command::SpeedNudge {
                up: true,
                by: DEFAULT_SPEED_NUDGE
            })
        );
        assert_eq!(
            parse("- 0.2"),
            Ok(Command::SpeedNudge { up: false, by: 20 })
        );
        assert_eq!(
            parse("i+ 1"),
            Ok(Command::InclineNudge { up: true, by: 10 })
        );
        assert!(parse("i- -1").is_err());
    }

    #[test]
    fn stop_forms() {
        assert_eq!(parse("stop"), Ok(Command::Stop));
        assert_eq!(parse("stop now"), Ok(Command::StopNow));
        assert!(parse("stop later").is_err());
    }

    #[test]
    fn mark_keeps_text() {
        assert_eq!(
            parse("mark  belt  feels slow "),
            Ok(Command::Mark("belt  feels slow".to_owned()))
        );
        assert!(parse("mark").is_err());
    }

    #[test]
    fn experiments() {
        assert_eq!(
            parse("ramp-test 2 5"),
            Ok(Command::RampTest { from: 200, to: 500 })
        );
        assert!(parse("ramp-test 2 2").is_err());
        assert!(parse("ramp-test 2").is_err());
        assert_eq!(parse("response-test 1"), Ok(Command::ResponseTest(1)));
        assert_eq!(parse("response-test 100"), Ok(Command::ResponseTest(100)));
        assert!(parse("response-test 0").is_err());
        assert!(parse("response-test 101").is_err());
        assert!(parse("response-test 70000").is_err());
    }

    #[test]
    fn waits() {
        assert_eq!(parse("listen 2.5"), Ok(Command::Listen(25)));
        assert_eq!(parse("wait 3600"), Ok(Command::Wait(36_000)));
        assert!(parse("wait 3600.1").is_err());
    }

    #[test]
    fn raw_requests() {
        assert_eq!(parse("raw start"), Ok(Command::Raw(RawCommand::Start)));
        assert_eq!(
            parse("raw request-control"),
            Ok(Command::Raw(RawCommand::RequestControl))
        );
        assert_eq!(
            parse("raw speed 3"),
            Ok(Command::Raw(RawCommand::Speed(300)))
        );
        assert_eq!(
            parse("raw incline -1"),
            Ok(Command::Raw(RawCommand::Incline(-10)))
        );
        assert_eq!(
            parse("raw hex 02 2C 01"),
            Ok(Command::Raw(RawCommand::Hex(vec![0x02, 0x2c, 0x01])))
        );
        assert_eq!(
            parse("raw hex 0x08 0x02"),
            Ok(Command::Raw(RawCommand::Hex(vec![0x08, 0x02])))
        );
        assert_eq!(
            parse("raw hex 022c01"),
            Ok(Command::Raw(RawCommand::Hex(vec![0x02, 0x2c, 0x01])))
        );
    }

    #[test]
    fn raw_hex_limits() {
        assert!(parse("raw hex").is_err());
        assert!(parse("raw hex 0").is_err());
        assert!(parse("raw hex zz").is_err());
        assert!(parse("raw hex +1").is_err());
        let twenty = "00".repeat(MAX_HEX_LEN);
        assert!(parse(&format!("raw hex {twenty}")).is_ok());
        assert!(parse(&format!("raw hex {twenty}00")).is_err());
    }
}
