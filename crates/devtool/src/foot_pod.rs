//! `fennecpace-dev foot-pod`: the computer as a foot pod with a constant speed, to try a watch
//! against the app's foot pod without a treadmill. The same peripheral as the app
//! (`fennecpace_ble::peripheral`), started on its own: it advertises, takes the watch, prints
//! every state and diagnostics note with a timestamp, and sends one RSC Measurement a second
//! with the speed given and the distance that speed covers since the start, until Ctrl-C;
//! then it unregisters everything.
//!
//! Connects to no treadmill and moves nothing, so it asks for no confirmation. This file
//! holds the platform-free parts: arguments, arithmetic, output lines.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fennecpace_ble::peripheral::{PeripheralState, Signal};
use fennecpace_ble::rsc::{self, Measurement};
use fennecpace_scan::time::utc_secs;

use crate::num::{kmh, parse_speed};

/// The subcommand's name, the first argument.
pub const NAME: &str = "foot-pod";
/// Default `--speed`: 10.00 km/h.
pub const DEFAULT_SPEED: u16 = 1000;
/// Lowest `--speed`: standing.
pub const MIN_SPEED: u16 = 0;
/// Highest `--speed`: 25.00 km/h, the app's highest speed cap.
pub const MAX_SPEED: u16 = 2500;
/// Time between two measurements, as the app sends them.
pub const SEND_EVERY: Duration = Duration::from_secs(1);
/// Longest wait for the unregistering after Ctrl-C.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Usage text of the subcommand.
#[must_use]
pub fn usage() -> String {
    format!(
        "\
fennecpace-dev foot-pod: this computer as a Bluetooth foot pod with a constant speed, to try a
watch without a treadmill. Prints every state and note; Ctrl-C stops and unregisters.
Connects to no treadmill. Linux (BlueZ) and Windows.

Usage: fennecpace-dev foot-pod [--speed <KM/H>]

Options:
  --speed <KM/H>   Speed sent, {} to {} (default {}); the distance grows with it
  -h, --help       Show this text
",
        kmh(MIN_SPEED),
        kmh(MAX_SPEED),
        kmh(DEFAULT_SPEED),
    )
}

/// What the subcommand's arguments ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parsed {
    /// Run with this speed, 0.01 km/h.
    Run(u16),
    /// Print the usage.
    Help,
}

/// Parses the arguments after `foot-pod`. Accepts `--speed value` and `--speed=value`.
///
/// # Errors
///
/// A message for unknown options, a missing value, a value that is not a speed, or one outside
/// [`MIN_SPEED`] to [`MAX_SPEED`].
pub fn parse<I, S>(args: I) -> Result<Parsed, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut speed = DEFAULT_SPEED;
    let mut it = args.into_iter().map(Into::into);
    while let Some(arg) = it.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        match name.as_str() {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--speed" => {
                let text = match inline {
                    Some(v) => v,
                    None => it.next().ok_or("--speed needs a value")?,
                };
                let value = parse_speed(&text).map_err(|e| format!("--speed: {e}"))?;
                if !(MIN_SPEED..=MAX_SPEED).contains(&value) {
                    return Err(format!(
                        "--speed must be {} to {} km/h, got {}",
                        kmh(MIN_SPEED),
                        kmh(MAX_SPEED),
                        kmh(value)
                    ));
                }
                speed = value;
            }
            _ => return Err(format!("unknown option {arg:?}")),
        }
    }
    Ok(Parsed::Run(speed))
}

/// Distance covered at `speed` (0.01 km/h) in `seconds`, in 1/10 m, the RSC unit: exact,
/// rounded down (0.01 km/h for one second is 1/36 of 1/10 m). Held at `u32::MAX`: the
/// service does not allow the total to roll over.
#[must_use]
pub fn total_distance(speed: u16, seconds: u64) -> u32 {
    let tenths = u128::from(speed) * u128::from(seconds) / 36;
    u32::try_from(tenths).unwrap_or(u32::MAX)
}

/// The RSC Measurement sent after `seconds` at `speed`, as the app builds it: cadence 0, no
/// stride length, total distance, running from [`rsc::RUNNING_FROM`].
#[must_use]
pub fn measurement(speed: u16, seconds: u64) -> Vec<u8> {
    Measurement {
        speed: rsc::speed_raw(u32::from(speed)),
        cadence: 0,
        stride_length: None,
        total_distance: Some(total_distance(speed, seconds)),
        running: speed >= rsc::RUNNING_FROM,
    }
    .encode()
}

/// A signal as the text after the timestamp.
#[must_use]
pub fn describe(signal: &Signal) -> String {
    match signal {
        Signal::State(state) => format!("state: {}", state_text(state)),
        Signal::Note(note) => format!("note:  {note}"),
    }
}

/// A state in words.
#[must_use]
pub fn state_text(state: &PeripheralState) -> String {
    match state {
        PeripheralState::Off => "off".to_owned(),
        PeripheralState::Advertising => "advertising (add a foot pod on the watch now)".to_owned(),
        PeripheralState::Connected => "watch connected, not subscribed yet".to_owned(),
        PeripheralState::Subscribed => "watch subscribed: sending speed".to_owned(),
        PeripheralState::Unavailable(reason) => format!("not available: {reason}"),
        PeripheralState::Failed(reason) => format!("failed: {reason}"),
    }
}

/// One output line: UTC time with milliseconds, then `text`.
#[must_use]
pub fn line(at: SystemTime, text: &str) -> String {
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let iso = utc_secs(since.as_secs()).iso;
    let stamp = iso.strip_suffix('Z').unwrap_or(&iso);
    format!("{stamp}.{:03}Z  {text}", since.subsec_millis())
}

/// The line about what is sent, after `seconds`.
#[must_use]
pub fn sending(speed: u16, seconds: u64) -> String {
    let tenths = total_distance(speed, seconds);
    format!(
        "sent:  {} km/h, total {}.{} m after {seconds} s",
        kmh(speed),
        tenths / 10,
        tenths % 10
    )
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    #[test]
    fn the_speed_defaults_to_ten() {
        assert_eq!(parse(Vec::<String>::new()), Ok(Parsed::Run(1000)));
        assert_eq!(parse(["--help"]), Ok(Parsed::Help));
    }

    #[test]
    fn the_speed_is_bounded() {
        assert_eq!(parse(["--speed", "0"]), Ok(Parsed::Run(0)));
        assert_eq!(parse(["--speed", "0.01"]), Ok(Parsed::Run(1)));
        assert_eq!(parse(["--speed=25.00"]), Ok(Parsed::Run(2500)));
        assert!(parse(["--speed", "25.01"]).is_err());
        assert!(parse(["--speed", "-0.01"]).is_err());
        assert!(parse(["--speed", "655.36"]).is_err());
        assert!(parse(["--speed", "10.001"]).is_err());
        assert!(parse(["--speed", "fast"]).is_err());
        assert!(parse(["--speed", ""]).is_err());
        assert!(parse(["--speed"]).is_err());
        assert!(parse(["--sped", "1"]).is_err());
        assert!(parse(["--raw"]).is_err());
    }

    #[test]
    fn distance_follows_the_speed_exactly() {
        // 10 km/h is 2.7 m/s: 27 tenths a second, rounded down; 1 h is 10 km exactly.
        assert_eq!(total_distance(1000, 0), 0);
        assert_eq!(total_distance(1000, 1), 27);
        assert_eq!(total_distance(1000, 3600), 100_000);
        assert_eq!(total_distance(0, 1_000_000), 0);
        // The smallest speed: 1/36 per second, no drift.
        assert_eq!(total_distance(1, 35), 0);
        assert_eq!(total_distance(1, 36), 1);
    }

    #[test]
    fn distance_saturates_instead_of_rolling_over() {
        // At 25 km/h the uint32 total (429 496 729.5 m) is reached after 61 847 529 s.
        let last = u64::from(u32::MAX) * 36 / 2500;
        assert_eq!(last, 61_847_529);
        assert_eq!(total_distance(2500, last), u32::MAX - 4);
        assert_eq!(total_distance(2500, last + 1), u32::MAX);
        assert_eq!(total_distance(2500, last + 2), u32::MAX);
        assert_eq!(total_distance(u16::MAX, u64::MAX), u32::MAX);
    }

    #[test]
    fn the_measurement_is_the_apps() {
        let value = measurement(1000, 3600);
        let decoded = Measurement::decode(&value).expect("decodes");
        assert_eq!(decoded.speed, rsc::speed_raw(1000));
        assert_eq!(decoded.cadence, 0);
        assert_eq!(decoded.stride_length, None);
        assert_eq!(decoded.total_distance, Some(100_000));
        assert!(decoded.running);
        assert!(
            !Measurement::decode(&measurement(799, 0))
                .expect("decodes")
                .running
        );
        assert!(
            Measurement::decode(&measurement(800, 0))
                .expect("decodes")
                .running
        );
    }

    #[test]
    fn lines_carry_a_utc_timestamp() {
        let at = UNIX_EPOCH + Duration::from_millis(1_765_447_200_123);
        assert_eq!(
            line(at, "state: off"),
            "2025-12-11T10:00:00.123Z  state: off"
        );
        assert_eq!(
            describe(&Signal::State(PeripheralState::Unavailable(
                "Bluetooth is off".to_owned()
            ))),
            "state: not available: Bluetooth is off"
        );
        assert_eq!(
            describe(&Signal::Note("device 1 connected".to_owned())),
            "note:  device 1 connected"
        );
        assert_eq!(
            sending(1000, 10),
            "sent:  10.00 km/h, total 27.7 m after 10 s"
        );
    }

    /// Safety tripwire: the subcommand never reaches for the treadmill.
    #[test]
    fn the_subcommand_only_sends_out() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("foot_pod.rs");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} unreadable: {e}", path.display()));
        // Split so that the list does not match itself.
        for word in [
            ["Trans", "port"].concat(),
            ["Belt", "Controller"].concat(),
            ["eng", "ine::"].concat(),
            ["fennecpace_", "ftms"].concat(),
            ["fennecpace_", "core"].concat(),
            ["fe", "ed("].concat(),
        ] {
            assert!(!text.contains(&word), "{} holds {word:?}", path.display());
        }
    }
}
