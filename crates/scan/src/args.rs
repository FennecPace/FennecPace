//! Command-line parsing, by hand: a handful of options do not justify a parser dependency.

use std::path::PathBuf;
use std::time::Duration;

use crate::sim::Profile;

/// Default scan time in seconds.
pub const DEFAULT_SCAN_SECS: u64 = 10;
/// Default listen time in seconds.
pub const DEFAULT_LISTEN_SECS: u64 = 20;
/// Longest accepted scan time in seconds.
pub const MAX_SCAN_SECS: u64 = 300;
/// Longest accepted listen time in seconds.
pub const MAX_LISTEN_SECS: u64 = 3600;

/// Usage text.
pub const USAGE: &str = "\
fennecpace-scan: inspect a Bluetooth fitness machine and write a JSON report.

Usage: fennecpace-scan [OPTIONS]

Options:
  --scan <SECONDS>      Scan time, 0 to 300 (default 10)
  --listen <SECONDS>    Listen time after connecting, 0 to 3600 (default 20)
  --device <TEXT>       Device to inspect: advertised name, address or id
  --adapter <INDEX>     Use only this Bluetooth adapter (default: all)
  --output <PATH>       Report file (default fennecpace-scan-<yyyymmdd-hhmmss>.json, UTC)
  --control             Test the control point. MOVES THE BELT. Asks for a typed confirmation
  --simulate [PROFILE]  Inspect a simulated treadmill instead: full-control (default),
                        incline-only, data-only, control-when-running,
                        refuses-but-obeys, refuses-and-ignores, speed-after-start,
                        starts-on-speed, no-pause or slow-commands
  -h, --help            Show this text
  -V, --version         Show the version

Without --control nothing is ever written to the machine.
";

/// Parsed options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// Scan time.
    pub scan: Duration,
    /// Listen time.
    pub listen: Duration,
    /// `--device`.
    pub device: Option<String>,
    /// `--adapter`.
    pub adapter: Option<usize>,
    /// `--output`.
    pub output: Option<PathBuf>,
    /// `--control`.
    pub control: bool,
    /// `--simulate`.
    pub simulate: Option<Profile>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            scan: Duration::from_secs(DEFAULT_SCAN_SECS),
            listen: Duration::from_secs(DEFAULT_LISTEN_SECS),
            device: None,
            adapter: None,
            output: None,
            control: false,
            simulate: None,
        }
    }
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run with these options.
    Run(Args),
    /// Print [`USAGE`].
    Help,
    /// Print the version.
    Version,
}

fn seconds(name: &str, value: &str, max: u64) -> Result<Duration, String> {
    let secs: u64 = value
        .parse()
        .map_err(|_| format!("{name} needs whole seconds, got {value:?}"))?;
    if secs > max {
        return Err(format!("{name} must be at most {max} seconds, got {secs}"));
    }
    Ok(Duration::from_secs(secs))
}

/// Parses the arguments after the program name. Accepts `--name value` and `--name=value`.
///
/// # Errors
///
/// A message for unknown options, missing or invalid values.
pub fn parse<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut out = Args::default();
    let mut it = args.into_iter().map(Into::into).peekable();
    while let Some(arg) = it.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let value = |it: &mut std::iter::Peekable<_>| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it.next().ok_or_else(|| format!("{name} needs a value")),
            }
        };
        match name.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--scan" => out.scan = seconds("--scan", &value(&mut it)?, MAX_SCAN_SECS)?,
            "--listen" => out.listen = seconds("--listen", &value(&mut it)?, MAX_LISTEN_SECS)?,
            "--device" => out.device = Some(value(&mut it)?),
            "--adapter" => {
                let v = value(&mut it)?;
                out.adapter = Some(
                    v.parse()
                        .map_err(|_| format!("--adapter needs an index, got {v:?}"))?,
                );
            }
            "--output" => out.output = Some(PathBuf::from(value(&mut it)?)),
            "--control" if inline.is_none() => out.control = true,
            "--simulate" => {
                let name = match inline {
                    Some(v) => Some(v),
                    None => it.next_if(|next: &String| !next.starts_with('-')),
                };
                out.simulate = Some(match name {
                    None => Profile::FullControl,
                    Some(n) => Profile::parse(&n).ok_or_else(|| {
                        format!(
                            "unknown simulator profile {n:?}; use one of: {}",
                            Profile::ALL.map(Profile::name).join(", ")
                        )
                    })?,
                });
            }
            _ => return Err(format!("unknown option {arg:?}")),
        }
    }
    Ok(Command::Run(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Args, String> {
        match parse(args.iter().copied())? {
            Command::Run(a) => Ok(a),
            other => Err(format!("{other:?}")),
        }
    }

    #[test]
    fn defaults() {
        assert_eq!(run(&[]), Ok(Args::default()));
        assert!(!Args::default().control);
    }

    #[test]
    fn values_both_forms() {
        let a = run(&[
            "--scan",
            "3",
            "--listen=0",
            "--device",
            "AA:BB",
            "--adapter=1",
        ]);
        let Ok(a) = a else { unreachable!("{a:?}") };
        assert_eq!(a.scan, Duration::from_secs(3));
        assert_eq!(a.listen, Duration::ZERO);
        assert_eq!(a.device.as_deref(), Some("AA:BB"));
        assert_eq!(a.adapter, Some(1));
    }

    #[test]
    fn duration_limits() {
        assert!(run(&["--listen", "3600"]).is_ok());
        assert!(run(&["--listen", "3601"]).is_err());
        assert!(run(&["--scan", "300"]).is_ok());
        assert!(run(&["--scan", "301"]).is_err());
        assert!(run(&["--scan", "0"]).is_ok());
        assert!(run(&["--scan", "-1"]).is_err());
        assert!(run(&["--scan", "1.5"]).is_err());
        assert!(run(&["--scan", "18446744073709551616"]).is_err());
        assert!(run(&["--scan"]).is_err());
    }

    #[test]
    fn simulate_profiles() {
        assert_eq!(
            run(&["--simulate"]).map(|a| a.simulate),
            Ok(Some(Profile::FullControl))
        );
        assert_eq!(
            run(&["--simulate", "data-only"]).map(|a| a.simulate),
            Ok(Some(Profile::DataOnly))
        );
        assert_eq!(
            run(&["--simulate=incline-only", "--control"]).map(|a| (a.simulate, a.control)),
            Ok((Some(Profile::InclineOnly), true))
        );
        // The next option is not taken as a profile.
        assert_eq!(
            run(&["--simulate", "--listen", "1"]).map(|a| a.simulate),
            Ok(Some(Profile::FullControl))
        );
        assert!(run(&["--simulate", "fast"]).is_err());
    }

    #[test]
    fn rejects_unknown_and_control_with_value() {
        assert!(run(&["--bogus"]).is_err());
        assert!(run(&["--control=yes"]).is_err());
        assert_eq!(parse(["-h"]), Ok(Command::Help));
        assert_eq!(parse(["--version"]), Ok(Command::Version));
    }
}
