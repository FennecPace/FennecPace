//! Command-line parsing, by hand, like `fennecpace-scan`.

use std::path::PathBuf;
use std::time::Duration;

use fennecpace_scan::sim::Profile;

use crate::num::{kmh, parse_incline, parse_speed, pct};

/// Default `--max-speed`: 6.00 km/h.
pub const DEFAULT_MAX_SPEED: u16 = 600;
/// Default `--max-incline`: 3.0 %.
pub const DEFAULT_MAX_INCLINE: i16 = 30;
/// Highest accepted `--max-speed`: 30.00 km/h, against typing 60 for 6.0.
pub const LIMIT_MAX_SPEED: u16 = 3000;
/// Highest accepted `--max-incline`: 40.0 %.
pub const LIMIT_MAX_INCLINE: i16 = 400;
/// Default watchdog in seconds.
pub const DEFAULT_WATCHDOG_SECS: u64 = 5;
/// Longest accepted watchdog in seconds.
pub const MAX_WATCHDOG_SECS: u64 = 60;
/// Default scan time in seconds.
pub const DEFAULT_SCAN_SECS: u64 = 10;
/// Longest accepted scan time in seconds.
pub const MAX_SCAN_SECS: u64 = 300;

/// Usage text.
pub fn usage() -> String {
    format!(
        "\
fennecpace-dev: drive a treadmill by hand, run measured experiments, log everything.
MOVES THE BELT. Asks for a typed confirmation on the terminal before connecting.

Usage: fennecpace-dev [OPTIONS]
       fennecpace-dev foot-pod [--speed <KM/H>]   (no treadmill; see foot-pod --help)

Options:
  --device <TEXT>         Device: advertised name, address or id (default: the only FTMS device)
  --adapter <INDEX>       Use only this Bluetooth adapter
  --scan <SECONDS>        Scan time, 1 to {MAX_SCAN_SECS} (default {DEFAULT_SCAN_SECS})
  --simulate [PROFILE]    Use the simulator: full-control (default), incline-only, data-only,
                          control-when-running, refuses-but-obeys, refuses-and-ignores,
                          speed-after-start, starts-on-speed, no-pause, slow-commands
  --max-speed <KM/H>      Session speed cap (default {}; at most {})
  --max-incline <%>       Session incline cap (default {}; at most {})
  --raw                   Allow the raw layer. Asks for a second typed confirmation
  --script <FILE>         Run the commands in FILE instead of reading them from the terminal
  --log <PATH>            Log file (default fennecpace-dev-<yyyymmdd-hhmmss>.jsonl, UTC)
  --watchdog <SECONDS>    Stop when no Treadmill Data arrives for this long while a target is
                          active, 1 to {MAX_WATCHDOG_SECS} (default {DEFAULT_WATCHDOG_SECS})
  -h, --help              Show this text
  -V, --version           Show the version

Type help in the session for the commands.
",
        kmh(DEFAULT_MAX_SPEED),
        kmh(LIMIT_MAX_SPEED),
        pct(DEFAULT_MAX_INCLINE),
        pct(LIMIT_MAX_INCLINE),
    )
}

/// Parsed options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// `--device`.
    pub device: Option<String>,
    /// `--adapter`.
    pub adapter: Option<usize>,
    /// `--scan`.
    pub scan: Duration,
    /// `--simulate`.
    pub simulate: Option<Profile>,
    /// `--max-speed`, 0.01 km/h.
    pub max_speed: u16,
    /// `--max-incline`, 0.1 %.
    pub max_incline: i16,
    /// `--raw`.
    pub raw: bool,
    /// `--script`.
    pub script: Option<PathBuf>,
    /// `--log`.
    pub log: Option<PathBuf>,
    /// `--watchdog`.
    pub watchdog: Duration,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            device: None,
            adapter: None,
            scan: Duration::from_secs(DEFAULT_SCAN_SECS),
            simulate: None,
            max_speed: DEFAULT_MAX_SPEED,
            max_incline: DEFAULT_MAX_INCLINE,
            raw: false,
            script: None,
            log: None,
            watchdog: Duration::from_secs(DEFAULT_WATCHDOG_SECS),
        }
    }
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    /// Run with these options.
    Run(Args),
    /// Print the usage.
    Help,
    /// Print the version.
    Version,
}

fn seconds(name: &str, value: &str, min: u64, max: u64) -> Result<Duration, String> {
    let secs: u64 = value
        .parse()
        .map_err(|_| format!("{name} needs whole seconds, got {value:?}"))?;
    if !(min..=max).contains(&secs) {
        return Err(format!("{name} must be {min} to {max} seconds, got {secs}"));
    }
    Ok(Duration::from_secs(secs))
}

/// Parses the arguments after the program name. Accepts `--name value` and `--name=value`.
///
/// # Errors
///
/// A message for unknown options, missing or invalid values.
pub fn parse<I, S>(args: I) -> Result<Parsed, String>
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
            "-h" | "--help" => return Ok(Parsed::Help),
            "-V" | "--version" => return Ok(Parsed::Version),
            "--device" => out.device = Some(value(&mut it)?),
            "--adapter" => {
                let v = value(&mut it)?;
                out.adapter = Some(
                    v.parse()
                        .map_err(|_| format!("--adapter needs an index, got {v:?}"))?,
                );
            }
            "--scan" => out.scan = seconds("--scan", &value(&mut it)?, 1, MAX_SCAN_SECS)?,
            "--watchdog" => {
                out.watchdog = seconds("--watchdog", &value(&mut it)?, 1, MAX_WATCHDOG_SECS)?;
            }
            "--max-speed" => {
                let v = parse_speed(&value(&mut it)?).map_err(|e| format!("--max-speed: {e}"))?;
                if v > LIMIT_MAX_SPEED {
                    return Err(format!(
                        "--max-speed is at most {} km/h",
                        kmh(LIMIT_MAX_SPEED)
                    ));
                }
                out.max_speed = v;
            }
            "--max-incline" => {
                let v =
                    parse_incline(&value(&mut it)?).map_err(|e| format!("--max-incline: {e}"))?;
                if v > LIMIT_MAX_INCLINE {
                    return Err(format!(
                        "--max-incline is at most {} %",
                        pct(LIMIT_MAX_INCLINE)
                    ));
                }
                out.max_incline = v;
            }
            "--raw" if inline.is_none() => out.raw = true,
            "--script" => out.script = Some(PathBuf::from(value(&mut it)?)),
            "--log" => out.log = Some(PathBuf::from(value(&mut it)?)),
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
    Ok(Parsed::Run(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Args, String> {
        match parse(args.iter().copied())? {
            Parsed::Run(a) => Ok(a),
            other => Err(format!("{other:?}")),
        }
    }

    #[test]
    fn defaults_are_the_documented_caps() {
        let a = run(&[]);
        assert_eq!(a, Ok(Args::default()));
        assert_eq!(Args::default().max_speed, 600);
        assert_eq!(Args::default().max_incline, 30);
        assert!(!Args::default().raw);
    }

    #[test]
    fn caps_limits() {
        assert_eq!(run(&["--max-speed", "30"]).map(|a| a.max_speed), Ok(3000));
        assert!(run(&["--max-speed", "30.01"]).is_err());
        assert!(run(&["--max-speed", "-1"]).is_err());
        assert!(run(&["--max-speed", "nan"]).is_err());
        assert_eq!(run(&["--max-incline=-2"]).map(|a| a.max_incline), Ok(-20));
        assert!(run(&["--max-incline", "40.1"]).is_err());
    }

    #[test]
    fn watchdog_limits() {
        assert!(run(&["--watchdog", "0"]).is_err());
        assert!(run(&["--watchdog", "1"]).is_ok());
        assert!(run(&["--watchdog", "60"]).is_ok());
        assert!(run(&["--watchdog", "61"]).is_err());
    }

    #[test]
    fn flags_and_profiles() {
        let a = run(&["--simulate", "incline-only", "--raw", "--script", "s.txt"]);
        let Ok(a) = a else { unreachable!("{a:?}") };
        assert_eq!(a.simulate, Some(Profile::InclineOnly));
        assert!(a.raw);
        assert_eq!(a.script, Some(PathBuf::from("s.txt")));
        assert_eq!(
            run(&["--simulate", "--raw"]).map(|a| a.simulate),
            Ok(Some(Profile::FullControl))
        );
        assert!(run(&["--raw=yes"]).is_err());
        assert!(run(&["--bogus"]).is_err());
        assert_eq!(parse(["-h"]), Ok(Parsed::Help));
    }
}
