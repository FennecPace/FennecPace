//! `fennecpace-dev` binary: arguments, the typed confirmations, Ctrl-C, the stdin reader, the
//! Bluetooth or simulator connection, and the log file. See the library docs.

use std::io::{BufRead as _, IsTerminal as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::SystemTime;

use fennecpace_ble::{Advertisement, Connection};
use fennecpace_devtool::args::{self, Args, Parsed};
use fennecpace_devtool::consent::{self, BeltConsent, RawConsent};
use fennecpace_devtool::engine::{Engine, Operator, Settings};
use fennecpace_devtool::foot_pod;
use fennecpace_devtool::log::Log;
use fennecpace_devtool::read_script;
use fennecpace_ftms::transport::Transport;
use fennecpace_scan::abort::{Abort, AbortHandle};
use fennecpace_scan::cli::{self, start_runtime};
use fennecpace_scan::link;
use fennecpace_scan::privacy::scrub_addresses;
use fennecpace_scan::select::{self, Selection};
use fennecpace_scan::sim::{self, SimTransport};
use fennecpace_scan::time;
use fennecpace_sim::SimulatedTreadmill;
use serde_json::{Value, json};
use tokio::runtime::Builder;
use tokio::sync::mpsc;

/// Longest wait for a control point response to a raw write.
const RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some(foot_pod::NAME) {
        return foot_pod_main(argv.get(1..).unwrap_or_default());
    }
    let args = match args::parse(argv) {
        Ok(Parsed::Run(args)) => args,
        Ok(Parsed::Help) => {
            print!("{}", args::usage());
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Version) => {
            println!("fennecpace-dev {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{}", args::usage());
            return ExitCode::from(2);
        }
    };
    // The script is checked before the confirmation, so a typo costs no trip to the belt.
    let script = match args.script.as_deref().map(read_script).transpose() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let stdin = std::io::stdin();
    let is_terminal = stdin.is_terminal();
    let belt = match consent::ask_belt(
        is_terminal,
        &mut stdin.lock(),
        &mut std::io::stderr(),
        args.max_speed,
        args.max_incline,
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let raw = if args.raw {
        match consent::ask_raw(
            &belt,
            is_terminal,
            &mut stdin.lock(),
            &mut std::io::stderr(),
        ) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        None
    };
    let runtime = match start_runtime(&mut Builder::new_multi_thread()) {
        Ok(runtime) => runtime,
        Err(code) => return code,
    };
    let code = runtime.block_on(run(args, script, belt, raw));
    // The stdin reader thread may still be blocked in a read; it must not keep the process.
    runtime.shutdown_background();
    ExitCode::from(code)
}

fn watch_ctrl_c(handle: AbortHandle) {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_err() {
            return;
        }
        handle.abort();
        eprintln!(
            "\ninterrupted: stopping the belt (Ctrl-C again exits at once WITHOUT stopping it)"
        );
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("exiting without the stop sequence: stop the belt on the console");
            std::process::exit(130);
        }
    });
}

fn stdin_lines() -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

async fn run(
    args: Args,
    script: Option<Vec<String>>,
    belt: BeltConsent,
    raw: Option<RawConsent>,
) -> u8 {
    let started = time::utc(SystemTime::now());
    let (handle, mut abort) = Abort::new();
    watch_ctrl_c(handle);
    let log_path = args
        .log
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("fennecpace-dev-{}.jsonl", started.compact)));
    let file = match std::fs::File::create(&log_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: cannot create the log {}: {e}", log_path.display());
            return 1;
        }
    };
    let log = Log::new(Box::new(std::io::LineWriter::new(file)));
    let stdin = stdin_lines();
    let ops = match script {
        Some(lines) => Operator::script(lines, stdin),
        None => Operator::interactive(stdin),
    };
    let settings = Settings {
        max_speed: args.max_speed,
        max_incline: args.max_incline,
        watchdog: args.watchdog,
        response_timeout: RESPONSE_TIMEOUT,
    };
    let header = |source: &str, device: Value, link: Value| {
        json!({
            "tool": "fennecpace-dev",
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "source": source,
            "simulator_profile": args.simulate.map(|p| p.name()),
            "device": device,
            "link": link,
            "caps": { "max_speed_raw": args.max_speed, "max_incline_raw": args.max_incline },
            "flags": {
                "raw": raw.is_some(),
                "script": args.script.as_ref().map(|p| p.display().to_string()),
                "watchdog_ms": time::millis(args.watchdog),
                "response_timeout_ms": time::millis(RESPONSE_TIMEOUT),
            },
            "log": log_path.display().to_string(),
            "started_at_utc": started.iso,
        })
    };
    println!("log: {}", log_path.display());
    if let Some(profile) = args.simulate {
        let sim = Arc::new(SimulatedTreadmill::new(profile.config()));
        let device = sim::advertisement(profile);
        let transport = SimTransport::connect(sim);
        let h = header("simulator", device_json(&device), Value::Null);
        return session(transport, belt, raw, settings, log, abort, h, ops)
            .await
            .0;
    }
    let mark = fennecpace_ble::trace::mark();
    let mut scan_errors = Vec::new();
    match bluetooth(&args, &mut abort, &mut scan_errors).await {
        Ok((connection, device)) => {
            let refused = connection.mtu_refused.as_deref().map(scrub_addresses);
            let link = json!({
                "mtu": connection.mtu,
                "mtu_refused": refused,
                "scan_errors": scan_errors,
            });
            let h = header("bluetooth", device_json(&device), link);
            let transport = connection.transport;
            let (code, transport, mut log) =
                session(transport, belt, raw, settings, log, abort, h, ops).await;
            log.record_bluetooth(&link::notes(&transport), &link::trace_lines(mark));
            code
        }
        Err(e) => {
            eprintln!("error: {e}");
            let mut log = log;
            let link = json!({ "mtu": null, "mtu_refused": null, "scan_errors": scan_errors });
            log.record("session_start", header("bluetooth", Value::Null, link));
            log.record(
                "session_end",
                json!({ "reason": "not_connected", "detail": e, "stop_outcome": "not_connected", "exit_code": 1 }),
            );
            log.record_bluetooth(&[], &link::trace_lines(mark));
            1
        }
    }
}

fn device_json(d: &Advertisement) -> Value {
    json!({ "name": d.name, "address": d.address, "id": d.id })
}

#[expect(clippy::too_many_arguments, reason = "one call per transport kind")]
async fn session<T: Transport>(
    transport: T,
    belt: BeltConsent,
    raw: Option<RawConsent>,
    settings: Settings,
    log: Log,
    abort: Abort,
    header: Value,
    mut ops: Operator,
) -> (u8, T, Log) {
    let mut engine = Engine::new(
        transport,
        belt,
        raw,
        settings,
        log,
        Box::new(std::io::stdout()),
        abort,
        header,
    );
    let code = engine.run(&mut ops).await.exit_code();
    let (transport, log) = engine.into_parts();
    (code, transport, log)
}

/// Scans, picks the device like `fennecpace-scan`, and connects. An adapter whose scan fails goes
/// into `scan_errors`, addresses removed.
async fn bluetooth(
    args: &Args,
    abort: &mut Abort,
    scan_errors: &mut Vec<String>,
) -> Result<(Connection, Advertisement), String> {
    let mut adapters = tokio::select! {
        r = fennecpace_ble::adapters() => r.map_err(|e| e.to_string())?,
        () = abort.wait() => return Err("interrupted".to_owned()),
    };
    if let Some(wanted) = args.adapter {
        adapters.retain(|a| a.index() == wanted);
        if adapters.is_empty() {
            return Err(format!("no adapter {wanted}"));
        }
    }
    eprintln!("scanning for {} s ...", args.scan.as_secs());
    let mut devices: Vec<Advertisement> = Vec::new();
    for adapter in &adapters {
        let found = tokio::select! {
            r = adapter.scan(args.scan) => r,
            () = abort.wait() => return Err("interrupted".to_owned()),
        };
        match found {
            Ok(list) => devices.extend(list),
            Err(e) => {
                let error = format!("scan on adapter {} failed: {e}", adapter.index());
                eprintln!("{error}");
                scan_errors.push(scrub_addresses(&error));
            }
        }
    }
    let filter = args.device.as_deref();
    let selection = select::select(&devices, filter);
    let Selection::Chosen(chosen) = selection else {
        return Err(selection.refusal(&devices, filter).unwrap_or_default());
    };
    let device = devices
        .get(chosen)
        .cloned()
        .ok_or_else(|| "selected device vanished".to_owned())?;
    let adapter = adapters
        .iter()
        .find(|a| a.index() == device.adapter_index)
        .ok_or_else(|| "the adapter of the device is gone".to_owned())?;
    let connection = cli::connect(adapter, &device, abort).await?;
    Ok((connection, device))
}

/// `fennecpace-dev foot-pod`: see `fennecpace_devtool::foot_pod`.
fn foot_pod_main(args: &[String]) -> ExitCode {
    let speed = match foot_pod::parse(args.iter().cloned()) {
        Ok(foot_pod::Parsed::Run(speed)) => speed,
        Ok(foot_pod::Parsed::Help) => {
            print!("{}", foot_pod::usage());
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{}", foot_pod::usage());
            return ExitCode::from(2);
        }
    };
    run_foot_pod(speed)
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn run_foot_pod(_speed: u16) -> ExitCode {
    eprintln!("error: foot-pod runs on Linux and Windows only");
    ExitCode::from(2)
}

/// Runs the pod until Ctrl-C or until it cannot go on. Exit code 0 after Ctrl-C, 1 when the
/// pod became unavailable or failed.
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn run_foot_pod(speed: u16) -> ExitCode {
    use fennecpace_ble::peripheral::{Config, FootPodPeripheral, PeripheralState, Signal};

    let say = |text: &str| println!("{}", foot_pod::line(SystemTime::now(), text));
    let runtime = match start_runtime(&mut Builder::new_current_thread()) {
        Ok(runtime) => runtime,
        Err(code) => return code,
    };
    let pod = FootPodPeripheral::new(Config {
        software_revision: env!("CARGO_PKG_VERSION").to_owned(),
    });
    let (tx, mut signals) = mpsc::unbounded_channel();
    let code = runtime.block_on(async {
        say(&format!(
            "foot pod: {} km/h, one measurement a second; Ctrl-C stops",
            fennecpace_devtool::num::kmh(speed)
        ));
        if let Err(e) = pod.start(Arc::new(move |signal| {
            let _ = tx.send(signal);
        })) {
            say(&format!("error: {e}"));
            return 1;
        }
        let mut ticker = tokio::time::interval(foot_pod::SEND_EVERY);
        let mut seconds: u64 = 0;
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let _ = pod.send(&foot_pod::measurement(speed, seconds));
                    if seconds.is_multiple_of(10) {
                        say(&foot_pod::sending(speed, seconds));
                    }
                    seconds = seconds.saturating_add(1);
                }
                signal = signals.recv() => {
                    let Some(signal) = signal else { return 1 };
                    say(&foot_pod::describe(&signal));
                    if matches!(
                        signal,
                        Signal::State(PeripheralState::Unavailable(_) | PeripheralState::Failed(_))
                    ) {
                        return 1;
                    }
                }
                _ = tokio::signal::ctrl_c() => {
                    say("Ctrl-C: stopping");
                    return 0;
                }
            }
        }
    });
    if !pod.stop_and_wait(foot_pod::STOP_TIMEOUT) {
        say("the pod did not stop in time; the system withdraws it when this program exits");
    }
    while let Ok(signal) = signals.try_recv() {
        say(&foot_pod::describe(&signal));
    }
    ExitCode::from(code)
}
