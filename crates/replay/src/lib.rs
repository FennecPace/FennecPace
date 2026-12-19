//! Replays the treadmill's side of a recorded session log, for tests.
//!
//! [`ReplayTreadmill`] reads a session log (the app's JSON Lines, see
//! [`fennecpace_scan::runlog`]) and plays the machine back on a virtual clock: the GATT setup
//! answers, the notifications at their recorded times, the answers to control point writes,
//! and the link drops. The app runs against it as against any [`Transport`], and every write
//! is compared with the one recorded: a [`Divergence`] when they differ.
//!
//! It is a fake machine for tests. It reaches no hardware, and no app build depends on it:
//! the app has it as a dev-dependency only.
//!
//! # Why a crate of its own
//!
//! It needs the log's records from `fennecpace-scan`, and `fennecpace-scan` depends on
//! `fennecpace-sim` (its `--simulate` mode). Inside `fennecpace-sim` it would close a cycle.
//! A crate above both keeps the simulator free of the log format and keeps the replay out of
//! every normal build.
//!
//! # Replaying a recorded log
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use fennecpace_replay::ReplayTreadmill;
//! let file = std::fs::File::open("fennecpace-log-20261211-101500.jsonl")?;
//! let machine = ReplayTreadmill::from_reader(std::io::BufReader::new(file))?;
//! let link = machine.connect()?; // hand `link` to the session, then move the clock:
//! machine.advance(std::time::Duration::from_millis(100));
//! for d in machine.divergences() {
//!     println!("{d}");
//! }
//! # drop(link);
//! # Ok(())
//! # }
//! ```
//!
//! [`Transport`]: fennecpace_ftms::transport::Transport

mod machine;
mod script;

#[cfg(test)]
mod tests;

use std::fmt;

pub use fennecpace_scan::runlog::TxOp;
pub use machine::{ReplayLink, ReplayTreadmill};

/// An operation of the app that does not match the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    /// When, on the log's clock (`t_ms` of the recorded link-up plus the link's time).
    pub t_ms: i64,
    /// What the app did.
    pub op: TxOp,
    /// On which characteristic.
    pub characteristic: u128,
    /// The recorded octets of a write, as hex; `None` when the log has no such operation left
    /// on this link.
    pub expected_hex: Option<String>,
    /// What the app wrote, as hex (writes only).
    pub got_hex: Option<String>,
}

impl fmt::Display for Divergence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let char = fennecpace_scan::runlog::char_text(self.characteristic);
        write!(f, "t_ms {}: {:?} on {char}: ", self.t_ms, self.op)?;
        match (&self.expected_hex, &self.got_hex) {
            (Some(expected), Some(got)) => write!(f, "expected {expected}, got {got}"),
            (None, Some(got)) => write!(f, "not in the log, got {got}"),
            (Some(expected), None) => write!(f, "expected {expected}, got nothing"),
            (None, None) => f.write_str("not in the log"),
        }
    }
}

/// Why a log cannot be replayed.
#[derive(Debug)]
#[non_exhaustive]
pub enum ReplayError {
    /// The log has no records.
    Empty,
    /// Treadmill traffic comes before the first `link up`: the recording started in the
    /// middle of a session, without the GATT setup.
    MidSession {
        /// The first such record.
        t_ms: i64,
    },
    /// The log never connects a treadmill.
    NoLink,
    /// The first link has no subscribe or read: no GATT setup to answer.
    NoSetup {
        /// Its `link up`.
        t_ms: i64,
    },
    /// The file could not be read as a session log.
    Read(fennecpace_scan::runlog::ReadError),
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("the session log is empty"),
            Self::MidSession { t_ms } => write!(
                f,
                "t_ms {t_ms}: treadmill traffic before any link up; the recording started \
                 during a session and has no GATT setup to replay"
            ),
            Self::NoLink => f.write_str("the session log never connects a treadmill"),
            Self::NoSetup { t_ms } => {
                write!(f, "t_ms {t_ms}: the first link has no GATT setup to replay")
            }
            Self::Read(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ReplayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(e) => Some(e),
            _ => None,
        }
    }
}

/// Why [`ReplayTreadmill::connect`] did not connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The log's clock has not reached the next `link up`.
    NotYet {
        /// The error the app recorded for a failed connect then, if any.
        recorded: Option<String>,
    },
    /// Every recorded link has been played.
    NoMoreLinks,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotYet {
                recorded: Some(error),
            } => f.write_str(error),
            Self::NotYet { recorded: None } => f.write_str("no link in the log at this time"),
            Self::NoMoreLinks => f.write_str("no more links in the log"),
        }
    }
}

impl std::error::Error for Refused {}
