//! `fennecpace-scan`: inspects a Bluetooth fitness machine and writes everything it exposes to
//! one versioned JSON file, plus a short summary on stdout.
//!
//! The report has to be enough to set the app up for the machine and to correct the codec
//! without having the machine at hand, so it is made to be read by programs first. Raw bytes
//! are always kept as hex next to every decoded value, and decode errors are recorded verbatim
//! instead of stopping the run.
//!
//! # Run
//!
//! ```text
//! fennecpace-scan                       # scan 10 s, inspect the only FTMS device, listen 20 s
//! fennecpace-scan --device <name|address|id> --listen 60 --output machine.json
//! fennecpace-scan --simulate incline-only   # no hardware: the simulator, same report
//! fennecpace-scan --control             # also test the control point: MOVES THE BELT
//! ```
//!
//! Read-only by default: without `--control` nothing is written to the machine. With it, see
//! [`control`] for exactly what is written and every guard around it.
//!
//! Exit code 0 when a report was written (even if steps failed; they are in `errors`), 1 when no
//! report could be written, 2 for a usage error or a refused `--control` (nothing written, no
//! report).
//!
//! # Report format, `report_version` 1
//!
//! Every field is always present; unknown or absent values are `null`. UUIDs appear as an
//! object `{ "uuid": "00002acd-0000-1000-8000-00805f9b34fb", "short": "0x2acd", "name":
//! "treadmill_data" }` (flattened into the surrounding object where noted with `…uuid`). Raw
//! values are lower-case hex without separators. Times `t_ms` are milliseconds since the
//! inspection started, just after connecting.
//!
//! ```text
//! report_version      1
//! tool                { name, version }
//! os                  { family, arch }            std::env::consts
//! source              "bluetooth" | "simulator"
//! simulator_profile   "full-control" | "incline-only" | "data-only" | ... | null, see [`sim::Profile`]
//! mode                "read_only" | "control"
//! started_at_utc, finished_at_utc   "YYYY-MM-DDTHH:MM:SSZ"
//! settings            { scan_ms, listen_ms, response_timeout_ms, device_filter, adapter_filter }
//! adapters[]          { index, info }
//! scan                { duration_ms, devices[] }
//!   devices[]         { adapter_index, id, address, name, rssi, tx_power,
//!                       flags { ftms, rsc, heart_rate }, services[] uuid,
//!                       manufacturer_data[] { company_id, hex }, service_data[] { service, hex },
//!                       mtu (null here) }
//! selected_device     same shape as devices[], mtu set; null if nothing was inspected
//! gatt                { services[] { …uuid, primary,
//!                         characteristics[] { …uuid, properties[], properties_raw, descriptors[] } } }
//! reads[]             { service, …uuid, raw_hex, length, text, error }
//!                       one per characteristic with the read property; text for UTF-8 strings
//! ftms                { service_present, control_point_present, characteristics[] uuid,
//!                       feature, speed_range, inclination_range }
//!   feature etc.      { raw_hex, length, decoded, decode_error, read_error } or null if absent
//!   feature.decoded   { fitness_machine_features, target_setting_features }, each
//!                       { raw "0x…", bits[] { bit, name, set } (all 17 named bits),
//!                         reserved_bits_set[] }
//!   speed_range.decoded        { unit_raw, minimum_raw, maximum_raw, increment_raw,
//!                                minimum_kmh, maximum_kmh, increment_kmh }
//!   inclination_range.decoded  { …_raw, minimum_percent, maximum_percent, increment_percent }
//! listen              { requested_ms, listened_ms,
//!                       ended_by "duration"|"interrupted"|"disconnected"|"error"|"not_run",
//!                       subscriptions[] { …uuid, ok, error },
//!                       counts { label: n }, treadmill_data_length_mismatches }
//! notifications[]     { t_ms, phase "listen"|"control", …uuid, raw_hex, length,
//!                       decoder "treadmill_data"|"fitness_machine_status"|
//!                               "control_point_response"|null,
//!                       decoded, decode_error,
//!                       treadmill_data { flags, flag_bits_set[], expected_length,
//!                                        length_matches_flags, expected_length_if_pace_uint8 }
//!                                      (null for other characteristics) }
//!   decoded Treadmill Data: { field: { raw, value, unit, not_available } } per present field
//! control             null in read-only mode, else
//!                     { consent, response_timeout_ms, stopped_early,
//!                       steps[] { action, sent, skipped_reason, request_hex, target,
//!                                 t_sent_ms, t_write_done_ms, error, timed_out,
//!                                 unmatched_indications[],
//!                                 response { t_ms, latency_ms, raw_hex, request_op_code,
//!                                            result_code, result, decode_error } } }
//!   target            { wanted_raw, unit_raw, sent_raw, rule }
//! classification      { outcome "A"|"B"|"C"|"D"|"undetermined", summary, read_only,
//!                       evidence[], feature_claims { speed_target, inclination_target } }
//! errors[]            { step, message }
//! link_trace[]        one line of text per step of the Bluetooth layer, with its duration and
//!                       result; empty for the simulator
//! ```
//!
//! Treadmill Data check: `expected_length` is what the flags announce under the current GATT
//! Specification Supplement (pace fields `uint16`). `length_matches_flags: false` flags a
//! packet that is shorter (it has a `decode_error`) or longer (the codec ignores what follows the
//! last announced field); `expected_length_if_pace_uint8` shows whether a one-octet pace field
//! would explain it.
//!
//! Training Status (`0x2ad3`) and RSC Measurement (`0x2a53`) have no decoder in the codec yet:
//! their packets carry `decoder: null` and hex only.
//!
//! # Structure
//!
//! Everything after "connected" is [`inspect::inspect`], generic over
//! `fennecpace_ftms::transport::Transport`; the GATT table and scan results are passed in. The
//! btleplug path (in the binary) and `run_simulated` both feed it.
//!
//! # As a library: the app's "Check my treadmill"
//!
//! The app uses this crate without its default feature `cli` (argument parsing, Ctrl-C, the
//! typed consent). It calls [`inspect::inspect_read_only`], which never runs [`control`]: a
//! [`control::ControlConsent`] is made only by `control::ask_consent`, which needs the `cli`
//! feature and a terminal. The app's own control test goes through the app's belt controller
//! and is recorded in the report by the app.
//!
//! - [`blank_report`], [`record_device`], [`apply_inspection`]: the same [`report::Report`].
//! - [`verdict`]: the key facts of an inspection and the verdict in plain words.
//! - [`privacy::redact`]: removes the Bluetooth address before a report leaves the device.
//! - [`runlog`]: the session log format (JSON Lines), its writer, reader and file helpers.
//! - [`report::AppReport`]: the report plus one top-level key `app`:
//!
//! ```text
//! app                 { verdict "should_work"|"data_only"|"not_ftms"|"unknown", or after a
//!                       control test "works"|"works_partly"|"control_failed", verdict_reason,
//!                       notes[], packet_limit, packets_dropped, redacted[], control_test }
//!   control_test      null, or { kind, ended_by, speed_control, incline_control, stop,
//!                       findings { start, control_needs_running_belt, pause, spacing_ms,
//!                                 obeys_despite_refusal },
//!                       steps[] { action, t_ms, duration_ms, asked_raw, sent_raw, unit,
//!                                 response, measured_raw, reached, outcome,
//!                                 exchange[] { t_ms, from, procedure, result, raw_hex },
//!                                 samples[] { t_ms, speed_raw, incline_raw }, note },
//!                       packet_limit, packets_dropped, packets[] (as notifications[]) }
//! ```
//!
//! `kind` is "short" or "extended". `response` is the answer of the machine, `outcome` (extended
//! test) what the belt did after it: "reached", "late", "held", "no_change" or "refused". Only
//! the measured value makes a step "reached"; `exchange` holds the commands and answers of the
//! step, `samples` the values measured during it. `findings` is what the app takes from the test
//! for this treadmill, null where the test did not find out. See [`report::ControlTest`],
//! [`report::TestStep`] and [`report::ControlFindings`].
//!
//! Each packet log (`notifications`, `app.control_test.packets`) holds at most
//! [`inspect::PACKET_LOG_LIMIT`] packets in an app report; later packets are counted in
//! `packets_dropped`.

pub mod abort;
#[cfg(feature = "cli")]
pub mod args;
pub mod classify;
pub mod control;
pub mod decode;
pub mod inspect;
pub mod names;
pub mod privacy;
pub mod report;
pub mod runlog;
pub mod select;
pub mod sim;
pub mod summary;
pub mod time;
pub mod verdict;

#[cfg(test)]
mod tests;

#[cfg(feature = "cli")]
use std::sync::Arc;

use fennecpace_ble::Advertisement;
#[cfg(feature = "cli")]
use fennecpace_ble::GattTable;
#[cfg(feature = "cli")]
use fennecpace_sim::SimulatedTreadmill;

#[cfg(feature = "cli")]
use crate::abort::Abort;
#[cfg(feature = "cli")]
use crate::args::Args;
#[cfg(feature = "cli")]
use crate::control::ControlConsent;
use crate::inspect::Inspection;
#[cfg(feature = "cli")]
use crate::inspect::{DEFAULT_RESPONSE_TIMEOUT, InspectOptions};
use crate::report::{
    DeviceEntry, FtmsSection, ListenSection, Os, REPORT_VERSION, Report, ScanSection, Settings,
    StepError, Tool,
};
#[cfg(feature = "cli")]
use crate::sim::Profile;

/// What a run is, for [`blank_report`].
#[derive(Debug, Clone)]
pub struct RunInfo {
    /// The tool that writes the report.
    pub tool: Tool,
    /// The simulator profile name, or `None` for a Bluetooth device.
    pub simulator_profile: Option<String>,
    /// Whether the run includes the control test of [`control`].
    pub control: bool,
    /// The run's settings.
    pub settings: Settings,
}

/// A report with the run's description and nothing found yet.
#[must_use]
pub fn blank_report(info: RunInfo, started_at_utc: String) -> Report {
    let listen_ms = info.settings.listen_ms;
    Report {
        report_version: REPORT_VERSION,
        tool: info.tool,
        os: Os {
            family: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
        source: if info.simulator_profile.is_some() {
            "simulator"
        } else {
            "bluetooth"
        },
        simulator_profile: info.simulator_profile,
        mode: if info.control { "control" } else { "read_only" },
        finished_at_utc: started_at_utc.clone(),
        started_at_utc,
        settings: info.settings,
        adapters: Vec::new(),
        scan: ScanSection {
            duration_ms: 0,
            devices: Vec::new(),
        },
        selected_device: None,
        gatt: None,
        reads: Vec::new(),
        ftms: FtmsSection::default(),
        listen: ListenSection {
            requested_ms: listen_ms,
            ended_by: "not_run",
            ..ListenSection::default()
        },
        notifications: Vec::new(),
        control: None,
        classification: classify::not_inspected("not run", !info.control),
        errors: Vec::new(),
        link_trace: Vec::new(),
    }
}

/// A report with the run's settings and nothing found yet.
#[cfg(feature = "cli")]
#[must_use]
pub fn new_report(args: &Args, started_at_utc: String) -> Report {
    blank_report(
        RunInfo {
            tool: Tool {
                name: "fennecpace-scan",
                version: env!("CARGO_PKG_VERSION"),
            },
            simulator_profile: args.simulate.map(|p| p.name().to_owned()),
            control: args.control,
            settings: Settings {
                scan_ms: control::millis(args.scan),
                listen_ms: control::millis(args.listen),
                response_timeout_ms: control::millis(DEFAULT_RESPONSE_TIMEOUT),
                device_filter: args.device.clone(),
                adapter_filter: args.adapter,
            },
        },
        started_at_utc,
    )
}

/// Records the one device a caller chose itself (the app's device list), with the link's ATT
/// MTU if it is known: it becomes the only scan entry and the selected device.
pub fn record_device(report: &mut Report, device: &Advertisement, mtu: Option<u16>) {
    let entry = DeviceEntry::new(device);
    report.scan.devices = vec![entry.clone()];
    report.selected_device = Some(DeviceEntry { mtu, ..entry });
}

/// Records the scan results and picks the device. Returns its index in `devices`, or `None`
/// after recording why nothing will be inspected.
pub fn record_scan(
    report: &mut Report,
    devices: &[Advertisement],
    filter: Option<&str>,
) -> Option<usize> {
    report.scan.devices = devices.iter().map(DeviceEntry::new).collect();
    let read_only = report.mode == "read_only";
    let why = match select::select(devices, filter) {
        select::Selection::Chosen(i) => {
            report.selected_device = devices.get(i).map(DeviceEntry::new);
            return Some(i);
        }
        select::Selection::NoFtms => {
            "no device advertises the Fitness Machine Service; pick one with --device".to_owned()
        }
        select::Selection::NotFound => {
            format!(
                "no device matches --device {:?}",
                filter.unwrap_or_default()
            )
        }
        select::Selection::Several(list) => {
            let names: Vec<String> = list
                .iter()
                .filter_map(|&i| devices.get(i))
                .map(|d| format!("{} ({})", d.name.as_deref().unwrap_or("no name"), d.address))
                .collect();
            format!(
                "several candidates, pick one with --device: {}",
                names.join(", ")
            )
        }
    };
    report.errors.push(StepError::new("select device", &why));
    report.classification = classify::not_inspected(&why, read_only);
    None
}

/// Copies an inspection into the report.
pub fn apply_inspection(report: &mut Report, inspection: Inspection) {
    report.gatt = Some(inspection.gatt);
    report.reads = inspection.reads;
    report.ftms = inspection.ftms;
    report.listen = inspection.listen;
    report.notifications = inspection.notifications;
    report.control = inspection.control;
    report.classification = inspection.classification;
    report.errors.extend(inspection.errors);
}

/// Inspects the simulator and returns the report and the simulator (for checking its state).
#[cfg(feature = "cli")]
pub async fn run_simulated(
    args: &Args,
    profile: Profile,
    consent: Option<ControlConsent>,
    abort: &mut Abort,
) -> (Report, Arc<SimulatedTreadmill>) {
    let started = time::utc(std::time::SystemTime::now());
    let mut report = new_report(args, started.iso);
    let config = profile.config();
    let sim = Arc::new(SimulatedTreadmill::new(config));
    let devices = [sim::advertisement(profile)];
    if record_scan(&mut report, &devices, args.device.as_deref()).is_some() {
        let gatt: GattTable = sim::gatt_table(&config);
        let mut transport = sim::SimTransport::connect(Arc::clone(&sim));
        let options = InspectOptions {
            listen: args.listen,
            response_timeout: DEFAULT_RESPONSE_TIMEOUT,
            ..InspectOptions::default()
        };
        let inspection = inspect::inspect(&mut transport, &gatt, &options, consent, abort).await;
        apply_inspection(&mut report, inspection);
    }
    report.finished_at_utc = time::utc(std::time::SystemTime::now()).iso;
    (report, sim)
}
