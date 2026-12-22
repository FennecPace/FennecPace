//! `fennecpace-dev`: a developer console for development sessions at a real treadmill. Drive it
//! by hand, watch what it reports, run small measured experiments, and leave a JSON Lines log
//! that programs can evaluate afterwards. **Safety-critical: it moves a real belt.**
//!
//! ```text
//! fennecpace-dev                              # scan, connect to the only FTMS device, prompt
//! fennecpace-dev --simulate                   # the simulator instead of Bluetooth
//! fennecpace-dev --max-speed 9 --max-incline 2 --raw --script probe.txt
//! ```
//!
//! `fennecpace-dev foot-pod [--speed <km/h>]` is a separate subcommand that moves nothing: the
//! computer acts as a Bluetooth foot pod with a constant speed (the app's "Send speed to a
//! watch", without a treadmill), see [`foot_pod`]. It asks for no confirmation.
//!
//! # Before anything moves
//!
//! On start the tool shows a warning (someone next to the belt, safety key in and within reach)
//! and asks for the word `move-belt`, typed on a terminal; with standard input not a terminal it
//! refuses. No flag skips it, `--script` included. `--raw` asks for a second, different word,
//! `raw-control`. Both happen before the tool connects.
//!
//! # Two layers
//!
//! **Safe layer** (always): every command becomes an `Intent` of
//! `fennecpace_core::control::belt::BeltController`, which clamps to the machine range and the
//! session caps, snaps to the machine increment, ramps speed (0.50 km/h per second by default),
//! writes speed only while the belt runs, and checks every write against its write gate. The
//! session caps come from `--max-speed` (default 6.00 km/h) and `--max-incline` (default
//! 3.0 %). `cap speed|incline` lowers them for the rest of the session; nothing raises them.
//!
//! **Raw layer** (`--raw` plus `raw-control`): writes one explicit control point request,
//! without the controller's ramp. What can reach the control point from it:
//!
//! | command | octets | checks |
//! |---|---|---|
//! | `raw request-control` | `00` | – |
//! | `raw reset` | `01` | – |
//! | `raw speed <km/h>` | `02 lo hi` | refused above the session speed cap, above the reported maximum, or without a usable reported range |
//! | `raw incline <%>` | `03 lo hi` | the same with the incline cap and range |
//! | `raw start` | `07` | – |
//! | `raw stop` / `raw pause` | `08 01` / `08 02` | – |
//! | `raw hex <octets>` | as typed, 1 to 20 | decoded first: a known request gets the check above; `02…`/`03…` that does not decode is refused; anything else needs the word `send` typed for that one write |
//!
//! Every raw write also needs: the link up, the connect sequence finished, a control point with
//! indications, and the belt controller idle (no command in flight, no speed or incline goal).
//! While a raw write waits for its answer, the controller's writes are held back. When the
//! machine accepts a raw speed, incline, start, stop, pause or reset, the controller is told as
//! if the machine had reported it in Fitness Machine Status (the machine does not report a
//! change to the client that made it, FTMS §4.17.1); the record is `controller_sync`.
//!
//! # Commands
//!
//! See [`command::HELP`]. In short: `speed`, `incline`, `+`/`-`, `i+`/`i-`, `start`, `stop`,
//! `stop now`, `pause`, `request-control`, `cap speed|incline`, `status`, `caps`, `listen`,
//! `wait`, `mark`, `ramp-test <from> <to>`, `response-test <n>`, `raw …`, `help`, `quit`.
//! `--script <file>` runs the same commands from a file (all lines are parsed before the
//! consent; the session ends with the stop sequence after the last line). During a script, any
//! line typed on the terminal (except an asked-for confirmation) stops the session.
//!
//! # Ending, always with the stop sequence
//!
//! `quit`, Ctrl-C, end of input, end of the script, a transport failure, a Treadmill Data or
//! control point indication that does not decode, or the watchdog (no Treadmill Data for
//! `--watchdog` seconds, default 5, while a target is active or the belt reports movement) all
//! end the session the same way: no more targets, then the controller's `StopNow` (the
//! machine's Stop if it has one, else a ramp to the machine minimum and a request to stop on the
//! console). While stopping, only Stop or Pause and speed targets at or below the current speed
//! are written. On a lost link the tool says so loudly, sends nothing more and does not
//! reconnect. A second Ctrl-C exits at once without the stop sequence.
//!
//! Exit code: 0 after `quit`, end of input or script, 130 after Ctrl-C, 1 after a failure
//! (watchdog, transport, undecodable data, link lost, connect failed), 2 for a usage error or a
//! refused confirmation (nothing connected).
//!
//! # Log, JSON Lines
//!
//! One object per line. Every object has `t_ms` (milliseconds since the tool started, monotonic)
//! and `type`. Raw octets are lower-case hex without separators; `…_raw` values are FTMS units
//! (speed 0.01 km/h, incline 0.1 %).
//!
//! ```text
//! session_start   tool, version, os, arch, source "bluetooth"|"simulator", simulator_profile,
//!                 device { name, address, id }, link { mtu, mtu_refused, scan_errors[] } or
//!                 null for the simulator, caps { max_speed_raw, max_incline_raw },
//!                 flags { raw, script, watchdog_ms, response_timeout_ms }, log, started_at_utc
//! subscribe       characteristic, error                 connect sequence
//! read            characteristic, hex, error            connect sequence
//! connected       capabilities { feature, speed_range, inclination_range, control_point,
//!                 status }, control, mode
//! command         line, source "stdin"|"script"         every line, as typed
//! command_error   error                                 the line did not parse
//! refused         reason                                a safe-layer command not sent
//! raw_refused     command, reason                       a raw command not sent
//! confirmation    hex, confirmed                        the per-write word for unknown hex
//! cp_write        source "controller"|"raw", hex, decoded, decode_error, note
//! write_blocked   source, hex, decoded, reason          a controller write held back
//! write_error     source, hex, error
//! cp_response     source "controller"|"raw"|"unmatched", hex, request_op_code, request,
//!                 result_code, result, latency_ms
//! response_timeout / raw_timeout                        no answer in time
//! notification    characteristic, hex, decoder, decoded, decode_error   every value received
//! effect          effect (variant name), detail (debug text), and for some: speed / incline
//!                 { requested_raw, target_raw, adjustment }, view { speed_raw, speed_goal_raw,
//!                 incline_raw, incline_goal_raw }; synthetic: true when caused by
//!                 controller_sync
//! controller_sync status_hex, request                   see "Two layers"
//! caps            max_speed_raw, max_incline_raw        after cap speed|incline
//! status          everything `status` shows
//! caps_shown      the text `caps` shows
//! mark            text
//! experiment      kind "ramp_test": method "raw_jump"|"safe_ramp", from_raw, to_raw,
//!                   tolerance_raw, note, there / back { goal_raw, reached, time_ms,
//!                   samples [ { t_ms, speed_raw } ] }
//!                 kind "response_test": method, axis, writes, values_raw, latencies_ms,
//!                   answered, failures, min_ms, max_ms, mean_ms
//!                 or kind and error when it was aborted
//! watchdog        silent_ms
//! link_lost       during
//! transport_error while, error
//! action_dropped  action, reason                        after a lost link
//! operator_line   line                                  typed during a script
//! stop_sequence   outcome "machine_stop_confirmed"|"stop_on_console"|"timed_out"|
//!                 "link_lost"|"not_connected"
//! session_end     reason, detail, stop_outcome, exit_code
//! bluetooth       after session_end, not for the simulator: notes[] { step, message } on how
//!                 the link ended, trace[] one line per step of the Bluetooth layer from the
//!                 adapter scan on (the newest 500), addresses removed
//! ```

pub mod args;
pub mod command;
pub mod consent;
pub mod engine;
pub mod foot_pod;
pub mod log;
pub mod num;
pub mod raw;

#[cfg(test)]
mod tests;

use std::path::Path;

use crate::command::Command;

/// Largest accepted script file.
pub const MAX_SCRIPT_BYTES: u64 = 1024 * 1024;

/// Reads a script and parses every line, so a typo is found before anything connects.
///
/// # Errors
///
/// A message naming the file problem or the first line that does not parse.
pub fn read_script(path: &Path) -> Result<Vec<String>, String> {
    let shown = path.display();
    let size = std::fs::metadata(path)
        .map_err(|e| format!("cannot read script {shown}: {e}"))?
        .len();
    if size > MAX_SCRIPT_BYTES {
        return Err(format!(
            "script {shown} is larger than {MAX_SCRIPT_BYTES} bytes"
        ));
    }
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("cannot read script {shown}: {e}"))?;
    check_script(&text).map_err(|e| format!("{shown}:{e}"))
}

/// Parses every line of a script.
///
/// # Errors
///
/// `"<line number>: <message>"` for the first line that does not parse.
pub fn check_script(text: &str) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for (index, line) in text.lines().enumerate() {
        match command::parse(line) {
            Ok(Command::Nothing) => {}
            Ok(_) => lines.push(line.trim().to_owned()),
            Err(e) => return Err(format!("{}: {e}", index + 1)),
        }
    }
    Ok(lines)
}
