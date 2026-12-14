//! `fennecpace-scan` binary: argument handling, the btleplug scan and connect, Ctrl-C, and
//! writing the report. See the library docs for the report format.

use std::io::IsTerminal as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

use fennecpace_ble::Advertisement;
use fennecpace_scan::abort::{Abort, AbortHandle};
use fennecpace_scan::args::{self, Args, Command, USAGE};
use fennecpace_scan::control::{self, ControlConsent};
use fennecpace_scan::inspect::{self, DEFAULT_RESPONSE_TIMEOUT, InspectOptions};
use fennecpace_scan::report::{AdapterEntry, Report, StepError};
use fennecpace_scan::{
    apply_inspection, classify, new_report, record_scan, run_simulated, summary, time,
};

fn main() -> ExitCode {
    let args = match args::parse(std::env::args().skip(1)) {
        Ok(Command::Run(args)) => args,
        Ok(Command::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Command::Version) => {
            println!("fennecpace-scan {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    // Consent is asked before anything else, so nobody waits next to a connected machine.
    let consent = if args.control {
        let stdin = std::io::stdin();
        let is_terminal = stdin.is_terminal();
        match control::ask_consent(is_terminal, &mut stdin.lock(), &mut std::io::stderr()) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        None
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(run(args, consent))
}

fn watch_ctrl_c(handle: AbortHandle) {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_err() {
            return;
        }
        handle.abort();
        eprintln!(
            "\ninterrupted: no further commands are sent; finishing the report \
             (Ctrl-C again quits without a report)"
        );
        if tokio::signal::ctrl_c().await.is_ok() {
            std::process::exit(130);
        }
    });
}

async fn run(args: Args, consent: Option<ControlConsent>) -> ExitCode {
    let started = time::utc(SystemTime::now());
    let (handle, mut abort) = Abort::new();
    watch_ctrl_c(handle);
    let mut report = match args.simulate {
        Some(profile) => run_simulated(&args, profile, consent, &mut abort).await.0,
        None => {
            let mut report = new_report(&args, started.iso.clone());
            let mark = fennecpace_ble::trace::mark();
            bluetooth(&args, consent, &mut abort, &mut report).await;
            report.link_trace = link_trace(mark);
            report
        }
    };
    report.finished_at_utc = time::utc(SystemTime::now()).iso;
    write(
        &report,
        args.output
            .unwrap_or_else(|| PathBuf::from(format!("fennecpace-scan-{}.json", started.compact))),
    )
}

fn write(report: &Report, path: PathBuf) -> ExitCode {
    let shown = path.display().to_string();
    let written = serde_json::to_string_pretty(report)
        .map_err(|e| e.to_string())
        .and_then(|mut json| {
            json.push('\n');
            std::fs::write(&path, json).map_err(|e| e.to_string())
        });
    match written {
        Ok(()) => {
            print!("{}", summary::render(report, Some(&shown)));
            ExitCode::SUCCESS
        }
        Err(e) => {
            print!("{}", summary::render(report, None));
            eprintln!("error: could not write the report to {shown}: {e}");
            ExitCode::FAILURE
        }
    }
}

fn give_up(report: &mut Report, step: &str, message: impl ToString) {
    let message = message.to_string();
    report.errors.push(StepError::new(step, &message));
    report.classification =
        classify::not_inspected(&format!("{step}: {message}"), report.mode == "read_only");
}

/// Scan, pick, connect and inspect over btleplug. Every failure ends up in the report.
async fn bluetooth(
    args: &Args,
    consent: Option<ControlConsent>,
    abort: &mut Abort,
    report: &mut Report,
) {
    let listed = tokio::select! {
        r = fennecpace_ble::adapters() => r,
        () = abort.wait() => return give_up(report, "bluetooth adapters", "interrupted"),
    };
    let mut adapters = match listed {
        Ok(a) => a,
        Err(e) => return give_up(report, "bluetooth adapters", e),
    };
    for a in &adapters {
        report.adapters.push(AdapterEntry {
            index: a.index(),
            info: a.info().await.ok(),
        });
    }
    if let Some(wanted) = args.adapter {
        adapters.retain(|a| a.index() == wanted);
        if adapters.is_empty() {
            return give_up(report, "bluetooth adapters", format!("no adapter {wanted}"));
        }
    }

    eprintln!("scanning for {} s ...", args.scan.as_secs());
    let scan_start = tokio::time::Instant::now();
    let mut scans = tokio::task::JoinSet::new();
    for a in adapters.clone() {
        let duration = args.scan;
        scans.spawn(async move { (a.index(), a.scan(duration).await) });
    }
    let mut devices: Vec<Advertisement> = Vec::new();
    loop {
        let next = tokio::select! {
            n = scans.join_next() => n,
            () = abort.wait() => {
                scans.abort_all();
                report.errors.push(StepError::new("scan", "interrupted"));
                break;
            }
        };
        match next {
            None => break,
            Some(Ok((_, Ok(found)))) => devices.extend(found),
            Some(Ok((index, Err(e)))) => {
                report
                    .errors
                    .push(StepError::new(format!("scan adapter {index}"), e));
            }
            Some(Err(e)) => report.errors.push(StepError::new("scan", e)),
        }
    }
    report.scan.duration_ms = control::millis(scan_start.elapsed());
    devices.sort_by_key(|d| d.adapter_index);
    if abort.is_set() {
        report.scan.devices = devices
            .iter()
            .map(fennecpace_scan::report::DeviceEntry::new)
            .collect();
        return give_up(report, "scan", "interrupted");
    }

    let Some(chosen) = record_scan(report, &devices, args.device.as_deref()) else {
        return;
    };
    let Some(device) = devices.get(chosen) else {
        return;
    };
    let Some(adapter) = adapters.iter().find(|a| a.index() == device.adapter_index) else {
        return give_up(report, "connect", "adapter of the device is gone");
    };
    eprintln!(
        "connecting to {} ...",
        device.name.as_deref().unwrap_or(&device.address)
    );
    let connected = tokio::select! {
        r = adapter.connect(&device.id) => r,
        () = abort.wait() => return give_up(report, "connect", "interrupted"),
    };
    let mut connection = match connected {
        Ok(c) => c,
        Err(e) => return give_up(report, "connect", e),
    };
    if let Some(d) = report.selected_device.as_mut() {
        d.mtu = Some(connection.mtu);
    }
    if let Some(reason) = &connection.mtu_refused {
        // Not fatal: the inspection goes on with the default MTU, which the report shows.
        eprintln!(
            "the device refused a larger MTU; going on with {} bytes",
            connection.mtu
        );
        report.errors.push(StepError::new("mtu", reason));
    }
    eprintln!(
        "connected; reading and listening for {} s ...",
        args.listen.as_secs()
    );
    let options = InspectOptions {
        listen: args.listen,
        response_timeout: DEFAULT_RESPONSE_TIMEOUT,
        ..InspectOptions::default()
    };
    let inspection = inspect::inspect(
        &mut connection.transport,
        &connection.gatt,
        &options,
        consent,
        abort,
    )
    .await;
    apply_inspection(report, inspection);
    if let Some(why) = connection.transport.link_end() {
        report
            .errors
            .push(fennecpace_scan::report::StepError::new("link ended", why));
    }
}

/// The Bluetooth trace since `mark`, with addresses removed, for the report.
fn link_trace(mark: u64) -> Vec<String> {
    fennecpace_ble::trace::lines(&fennecpace_ble::trace::since(mark))
        .iter()
        .map(|line| fennecpace_scan::runlog::scrub(line))
        .collect()
}
