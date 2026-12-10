//! The typed confirmations, through the one of `fennecpace-scan --control`
//! (`fennecpace_scan::control::ask_word`): the warning is shown, the exact word must be typed on
//! a terminal, and no flag can stand in for it.

use std::io::{BufRead, Write};

pub use fennecpace_scan::control::answer_matches;
use fennecpace_scan::control::{ConsentRefusal, ask_word};

use crate::num::{kmh, pct};

/// The word that allows the tool to move the belt at all.
pub const BELT_WORD: &str = "move-belt";

/// The second word, for the raw layer.
pub const RAW_WORD: &str = "raw-control";

/// The word that sends one raw hex write that does not decode as a known FTMS request.
pub const HEX_WORD: &str = "send";

/// Permission to move the belt. Only [`ask_belt`] makes one.
#[derive(Debug)]
pub struct BeltConsent(());

/// Permission to use the raw layer. Only [`ask_raw`] makes one.
#[derive(Debug)]
pub struct RawConsent(());

impl BeltConsent {
    /// For tests inside this crate only.
    #[cfg(test)]
    pub(crate) const fn granted_for_test() -> Self {
        Self(())
    }
}

impl RawConsent {
    /// For tests inside this crate only.
    #[cfg(test)]
    pub(crate) const fn granted_for_test() -> Self {
        Self(())
    }
}

/// Why a confirmation was not given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Standard input is not a terminal, so nobody can have typed the word.
    NotATerminal,
    /// Something else, or nothing, was typed.
    Declined,
    /// Reading the answer failed.
    Io(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotATerminal => f.write_str(
                "this tool moves the belt and needs an interactive terminal to type the \
                 confirmation; refusing",
            ),
            Self::Declined => f.write_str("confirmation not given; nothing was sent"),
            Self::Io(e) => write!(f, "could not read the confirmation: {e}"),
        }
    }
}

/// The warning before [`BELT_WORD`].
#[must_use]
pub fn belt_warning(max_speed: u16, max_incline: i16) -> String {
    format!(
        "\
WARNING: fennecpace-dev sends commands to the treadmill. The belt WILL move.

  * Someone must stand next to the treadmill for the whole session.
  * The safety key must be in, and within reach. Pull it to stop the belt.
  * Nobody on the belt unless they intend to be.

Session caps: speed at most {} km/h, incline at most {} %. They can be lowered in the
session, raised only by restarting with new flags. quit, Ctrl-C, end of input, a lost data
stream or any error stops the belt (or tells you to stop it on the console) and exits.
",
        kmh(max_speed),
        pct(max_incline)
    )
}

/// The warning before [`RAW_WORD`].
pub const RAW_WARNING: &str = "\
WARNING: --raw allows writing control point requests directly, without the belt controller.

  * No ramp: a raw speed jumps straight to the value. The machine accelerates as fast as it can.
  * Start, Stop, Pause and Reset are sent as typed.
  * Speed and incline values are still refused above the session caps and the machine range.
  * Hex that is not a known FTMS request asks for one more confirmation each time.
";

fn ask(
    is_terminal: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
    warning: &str,
    word: &str,
) -> Result<(), Refusal> {
    ask_word(is_terminal, input, output, warning, word).map_err(|refusal| match refusal {
        ConsentRefusal::NotATerminal => Refusal::NotATerminal,
        ConsentRefusal::Declined => Refusal::Declined,
        ConsentRefusal::Io(e) => Refusal::Io(e),
    })
}

/// Shows [`belt_warning`] and asks for [`BELT_WORD`].
///
/// # Errors
///
/// [`Refusal`] unless the word was typed on a terminal.
pub fn ask_belt(
    is_terminal: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
    max_speed: u16,
    max_incline: i16,
) -> Result<BeltConsent, Refusal> {
    ask(
        is_terminal,
        input,
        output,
        &belt_warning(max_speed, max_incline),
        BELT_WORD,
    )
    .map(|()| BeltConsent(()))
}

/// Shows [`RAW_WARNING`] and asks for [`RAW_WORD`]. Needs the belt consent first.
///
/// # Errors
///
/// [`Refusal`] unless the word was typed on a terminal.
pub fn ask_raw(
    _belt: &BeltConsent,
    is_terminal: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<RawConsent, Refusal> {
    ask(is_terminal, input, output, RAW_WARNING, RAW_WORD).map(|()| RawConsent(()))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn belt_needs_terminal_and_exact_word() {
        let mut out = Vec::new();
        let mut yes = Cursor::new(format!("{BELT_WORD}\n"));
        assert_eq!(
            ask_belt(false, &mut yes, &mut out, 600, 30).err(),
            Some(Refusal::NotATerminal)
        );
        assert!(out.is_empty());
        let mut yes = Cursor::new(format!("{BELT_WORD}\r\n"));
        assert!(ask_belt(true, &mut yes, &mut out, 600, 30).is_ok());
        let shown = String::from_utf8_lossy(&out);
        assert!(shown.contains("safety key"));
        assert!(shown.contains("6.00 km/h"));
        for wrong in [
            "",
            "\n",
            "y\n",
            "MOVE-BELT\n",
            " move-belt\n",
            "raw-control\n",
        ] {
            let mut input = Cursor::new(wrong);
            assert_eq!(
                ask_belt(true, &mut input, &mut Vec::new(), 600, 30).err(),
                Some(Refusal::Declined),
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn raw_needs_its_own_word() {
        let belt = BeltConsent::granted_for_test();
        let mut input = Cursor::new(format!("{BELT_WORD}\n"));
        assert_eq!(
            ask_raw(&belt, true, &mut input, &mut Vec::new()).err(),
            Some(Refusal::Declined)
        );
        let mut input = Cursor::new(format!("{RAW_WORD}\n"));
        assert_eq!(
            ask_raw(&belt, false, &mut input, &mut Vec::new()).err(),
            Some(Refusal::NotATerminal)
        );
        let mut input = Cursor::new(format!("{RAW_WORD}\n"));
        assert!(ask_raw(&belt, true, &mut input, &mut Vec::new()).is_ok());
    }

    #[test]
    fn prompts_and_refusals_read_exactly_as_before() {
        let mut out = Vec::new();
        let mut input = Cursor::new(format!("{BELT_WORD}\n"));
        assert!(ask_belt(true, &mut input, &mut out, 600, 30).is_ok());
        assert_eq!(
            String::from_utf8_lossy(&out),
            format!(
                "{}\nType move-belt and press Enter to continue, anything else cancels: ",
                belt_warning(600, 30)
            )
        );
        let belt = BeltConsent::granted_for_test();
        let mut out = Vec::new();
        let mut input = Cursor::new(format!("{RAW_WORD}\n"));
        assert!(ask_raw(&belt, true, &mut input, &mut out).is_ok());
        assert_eq!(
            String::from_utf8_lossy(&out),
            format!(
                "{RAW_WARNING}\nType raw-control and press Enter to continue, anything else cancels: "
            )
        );
        assert_eq!(
            Refusal::NotATerminal.to_string(),
            "this tool moves the belt and needs an interactive terminal to type the \
             confirmation; refusing"
        );
        assert_eq!(
            Refusal::Declined.to_string(),
            "confirmation not given; nothing was sent"
        );
        assert_eq!(
            Refusal::Io("closed".to_owned()).to_string(),
            "could not read the confirmation: closed"
        );
    }
}
