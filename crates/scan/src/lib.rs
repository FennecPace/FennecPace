//! `fennecpace-scan`: inspects a Bluetooth fitness machine and writes everything it exposes to
//! one versioned JSON file, plus a short summary on stdout.
//!
//! The report is meant mainly for an AI agent that sets the app up for the machine and fixes
//! the codec, secondarily for a person. Raw bytes are always kept as hex next to every decoded
//! value, and decode errors are recorded verbatim instead of stopping the run.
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
//! simulator_profile   "full-control" | "incline-only" | "data-only" | null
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
//! ```
//!
//! Treadmill Data check: `expected_length` is what the flags announce under the current GATT
//! Specification Supplement (pace fields `uint16`). `length_matches_flags: false` flags a
//! packet the codec will misread; `expected_length_if_pace_uint8` shows whether a one-octet pace
//! field would explain it.
//!
//! Training Status (`0x2ad3`) and RSC Measurement (`0x2a53`) have no decoder in the codec yet:
//! their packets carry `decoder: null` and hex only.
//!
//! # Structure
//!
//! Everything after "connected" is [`inspect::inspect`], generic over
//! `fennecpace_ftms::transport::Transport`; the GATT table and scan results are passed in. The
//! btleplug path (in the binary) and [`run_simulated`] both feed it.

pub mod abort;
pub mod args;
pub mod classify;
pub mod control;
pub mod decode;
pub mod inspect;
pub mod names;
pub mod report;
pub mod select;
pub mod sim;
pub mod summary;
pub mod time;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use fennecpace_ble::{Advertisement, GattTable};
use fennecpace_sim::SimulatedTreadmill;

use crate::abort::Abort;
use crate::args::Args;
use crate::control::ControlConsent;
use crate::inspect::{DEFAULT_RESPONSE_TIMEOUT, InspectOptions, Inspection};
use crate::report::{
    DeviceEntry, FtmsSection, ListenSection, Os, REPORT_VERSION, Report, ScanSection, Settings,
    StepError, Tool,
};
use crate::sim::Profile;

/// A report with the run's settings and nothing found yet.
#[must_use]
pub fn new_report(args: &Args, started_at_utc: String) -> Report {
    Report {
        report_version: REPORT_VERSION,
        tool: Tool {
            name: "fennecpace-scan",
            version: env!("CARGO_PKG_VERSION"),
        },
        os: Os {
            family: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
        source: if args.simulate.is_some() {
            "simulator"
        } else {
            "bluetooth"
        },
        simulator_profile: args.simulate.map(|p| p.name().to_owned()),
        mode: if args.control { "control" } else { "read_only" },
        finished_at_utc: started_at_utc.clone(),
        started_at_utc,
        settings: Settings {
            scan_ms: control::millis(args.scan),
            listen_ms: control::millis(args.listen),
            response_timeout_ms: control::millis(DEFAULT_RESPONSE_TIMEOUT),
            device_filter: args.device.clone(),
            adapter_filter: args.adapter,
        },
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
            requested_ms: control::millis(args.listen),
            ended_by: "not_run",
            ..ListenSection::default()
        },
        notifications: Vec::new(),
        control: None,
        classification: classify::not_inspected("not run", !args.control),
        errors: Vec::new(),
    }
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
        };
        let inspection = inspect::inspect(&mut transport, &gatt, &options, consent, abort).await;
        apply_inspection(&mut report, inspection);
    }
    report.finished_at_utc = time::utc(std::time::SystemTime::now()).iso;
    (report, sim)
}
