//! "Check my treadmill" in the driver: connects the device on a link of its own and runs the
//! scanner's read-only inspection on it (`fennecpace_scan::inspect::inspect_read_only`, the same
//! code as the command-line tool). Nothing is written to the machine here.
//!
//! The check never shares a task or a queue with the app's treadmill link. It ends by itself
//! (listen time over, link lost) or when its [`Abort`] is raised; either way it closes its
//! link.

use std::sync::Arc;
use std::time::SystemTime;

use fennecpace_ble::{Adapter, Advertisement, BleError, GattTable};
use fennecpace_ftms::transport::Transport;
use fennecpace_scan::abort::Abort;
use fennecpace_scan::inspect::{
    DEFAULT_RESPONSE_TIMEOUT, InspectOptions, PACKET_LOG_LIMIT, Stage, inspect_read_only,
};
use fennecpace_scan::report::{AdapterEntry, Report, Settings, StepError, Tool};
use fennecpace_scan::sim::{self, Profile, SimTransport};
use fennecpace_scan::verdict::Facts;
use fennecpace_scan::{RunInfo, apply_inspection, blank_report, record_device, time};
use fennecpace_sim::{SimConfig, SimulatedTreadmill};
use tokio::sync::mpsc::UnboundedSender;

use super::Event;
use crate::model::Input;
use crate::model::check::{CheckDone, LISTEN};

/// How long a Bluetooth connect is retried after: the app's own link to the same device may
/// still be closing when the check starts.
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

fn millis(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// An empty report of this app for a check that starts now.
#[must_use]
pub fn new_report(profile: Option<Profile>) -> Report {
    blank_report(
        RunInfo {
            tool: Tool {
                name: "fennecpace",
                version: crate::update::build_version(),
            },
            simulator_profile: profile.map(|p| p.name().to_owned()),
            control: false,
            settings: Settings {
                scan_ms: millis(super::ble::SCAN_TIME),
                listen_ms: millis(LISTEN),
                response_timeout_ms: millis(DEFAULT_RESPONSE_TIMEOUT),
                device_filter: None,
                adapter_filter: None,
            },
        },
        time::utc(SystemTime::now()).iso,
    )
}

/// Inspects a connected device read-only and completes `report`. `stage` hears each stage as
/// it begins. Closes the link.
pub async fn inspect<T: Transport>(
    transport: &mut T,
    gatt: &GattTable,
    mut report: Report,
    abort: &mut Abort,
    stage: &mut (dyn FnMut(Stage) + Send),
) -> CheckDone {
    let options = InspectOptions {
        listen: LISTEN,
        response_timeout: DEFAULT_RESPONSE_TIMEOUT,
        max_packets: PACKET_LOG_LIMIT,
    };
    let inspection = inspect_read_only(transport, gatt, &options, abort, stage).await;
    let facts = Facts::of(&inspection);
    let packets_dropped = inspection.packets_dropped;
    apply_inspection(&mut report, inspection);
    report.finished_at_utc = time::utc(SystemTime::now()).iso;
    CheckDone {
        report,
        facts,
        packets_dropped,
    }
}

/// A fresh simulated machine of this profile, connected, with its GATT table and the report
/// that names it. The machine is returned too, so a test can act on it.
#[must_use]
pub fn simulated(
    profile: Profile,
    config: SimConfig,
) -> (Arc<SimulatedTreadmill>, SimTransport, GattTable, Report) {
    let machine = Arc::new(SimulatedTreadmill::new(config));
    let mut report = new_report(Some(profile));
    record_device(&mut report, &sim::advertisement(profile), None);
    let transport = SimTransport::connect(Arc::clone(&machine));
    (machine, transport, sim::gatt_table(&config), report)
}

fn stage_sender(
    generation: u64,
    events: &UnboundedSender<Event>,
) -> impl FnMut(Stage) + Send + use<> {
    let events = events.clone();
    move |stage| {
        // A closed receiver means the driver is shutting down; nobody is left to tell.
        let _ = events.send(Event::Check(generation, Input::CheckStage(stage)));
    }
}

/// The task of a check of the simulator.
pub(super) async fn run_simulated(
    profile: Profile,
    config: SimConfig,
    generation: u64,
    mut abort: Abort,
    events: UnboundedSender<Event>,
) {
    let (_machine, mut transport, gatt, report) = simulated(profile, config);
    let mut stage = stage_sender(generation, &events);
    let done = inspect(&mut transport, &gatt, report, &mut abort, &mut stage).await;
    // As above.
    let _ = events.send(Event::Check(generation, Input::CheckDone(Box::new(done))));
}

/// The task of a check of a Bluetooth device the last scan found.
pub(super) async fn run_bluetooth(
    adapter: Adapter,
    device: Advertisement,
    generation: u64,
    mut abort: Abort,
    events: UnboundedSender<Event>,
) {
    let send = |input: Input| {
        // As above.
        let _ = events.send(Event::Check(generation, input));
    };
    let mark = fennecpace_ble::trace::mark();
    let mut report = new_report(None);
    report.adapters.push(AdapterEntry {
        index: adapter.index(),
        info: adapter.info().await.ok(),
    });
    // Cancelled while connecting: the platform is asked to drop the attempt or the half-made
    // link (dropping the future alone would not end it on every platform).
    let cancelled = |abort: &Abort| {
        let mut abort = abort.clone();
        async move { abort.wait().await }
    };
    let connect = async {
        match adapter.connect_unless(&device.id, cancelled(&abort)).await {
            Err(error) if !matches!(error, BleError::Cancelled) => {
                tokio::select! {
                    () = tokio::time::sleep(RETRY_AFTER) => {}
                    () = cancelled(&abort) => return Err(BleError::Cancelled),
                }
                adapter.connect_unless(&device.id, cancelled(&abort)).await
            }
            done => done,
        }
    };
    let connected = connect.await;
    if abort.is_set() {
        if let Ok(mut connection) = connected {
            // Made just as the check was cancelled: closed again.
            let _ = connection.transport.disconnect().await;
        }
        return;
    }
    let mut connection = match connected {
        Ok(connection) => connection,
        Err(error) => return send(Input::CheckFailed(error.plain())),
    };
    fennecpace_ble::trace::note("check: connected, inspection begins");
    record_device(&mut report, &device, Some(connection.mtu));
    if let Some(reason) = &connection.mtu_refused {
        // Not fatal: the check goes on with the default MTU, which the report shows.
        report.errors.push(StepError::new("mtu", reason));
    }
    let mut stage = stage_sender(generation, &events);
    let done = inspect(
        &mut connection.transport,
        &connection.gatt,
        report,
        &mut abort,
        &mut stage,
    )
    .await;
    let mut done = done;
    link_notes(&connection.transport, &mut done.report);
    done.report.link_trace = trace_lines(mark);
    send(Input::CheckDone(Box::new(done)));
}

/// Most lines of the Bluetooth trace in one report: a check is a few dozen steps, so this only
/// bounds the file when something loops.
const TRACE_LINES: usize = 500;

/// The Bluetooth trace since `mark` for the report: addresses removed, at most [`TRACE_LINES`]
/// lines, the newest kept (the end of a link is what a report is read for).
fn trace_lines(mark: u64) -> Vec<String> {
    let lines = fennecpace_ble::trace::lines(&fennecpace_ble::trace::since(mark));
    let skipped = lines.len().saturating_sub(TRACE_LINES);
    let mut kept: Vec<String> = Vec::new();
    if skipped > 0 {
        kept.push(format!("({skipped} earlier line(s) left out)"));
    }
    kept.extend(
        lines
            .iter()
            .skip(skipped)
            .map(|line| fennecpace_scan::runlog::scrub(line)),
    );
    kept
}

/// Adds what the transport knows about the link's end to the report: without it a report says
/// only that the link was gone.
fn link_notes(transport: &fennecpace_ble::BleTransport, report: &mut Report) {
    if let Some(why) = transport.link_end() {
        report.errors.push(StepError::new("link ended", why));
    }
    let stale = transport.stale_disconnect_events();
    if stale > 0 {
        report.errors.push(StepError::new(
            "link",
            format!("ignored {stale} disconnect event(s) of an earlier link; the link was up"),
        ));
    }
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use fennecpace_scan::verdict::{Verdict, assess};

    use super::*;

    async fn check(profile: Profile) -> (CheckDone, Vec<Stage>) {
        let (_machine, mut transport, gatt, report) = simulated(profile, profile.config());
        let stages = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&stages);
        let mut stage = move |s: Stage| seen.lock().expect("stages").push(s);
        let done = inspect(
            &mut transport,
            &gatt,
            report,
            &mut Abort::never(),
            &mut stage,
        )
        .await;
        let stages = stages.lock().expect("stages").clone();
        (done, stages)
    }

    #[tokio::test(start_paused = true)]
    async fn each_simulator_profile_gets_its_verdict_and_the_app_is_named() {
        for (profile, verdict) in [
            (Profile::FullControl, Verdict::ShouldWork),
            (Profile::InclineOnly, Verdict::ShouldWork),
            (Profile::DataOnly, Verdict::DataOnly),
        ] {
            let (done, stages) = check(profile).await;
            assert_eq!(assess(&done.facts).verdict, verdict, "{profile:?}");
            assert_eq!(
                stages,
                [Stage::Reading, Stage::Listening, Stage::Closing],
                "{profile:?}"
            );
            assert_eq!(done.report.tool.name, "fennecpace");
            assert_eq!(done.report.tool.version, env!("CARGO_PKG_VERSION"));
            assert_eq!(done.report.os.family, std::env::consts::OS);
            assert_eq!(done.report.mode, "read_only");
            assert_eq!(done.report.control, None, "nothing was written");
            assert_eq!(done.report.listen.listened_ms, 20_000);
            assert!(done.facts.data_packets >= 19, "1 Hz for 20 s");
            assert_eq!(done.packets_dropped, 0);
            assert!(done.report.selected_device.is_some());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_read_only_check_writes_nothing_to_the_machine() {
        let (machine, mut transport, gatt, report) =
            simulated(Profile::FullControl, Profile::FullControl.config());
        let before = machine.state();
        let _done = inspect(
            &mut transport,
            &gatt,
            report,
            &mut Abort::never(),
            &mut |_| {},
        )
        .await;
        let after = machine.state();
        assert_eq!(after.belt, before.belt);
        assert_eq!(after.target_speed, before.target_speed);
        assert_eq!(after.target_incline, before.target_incline);
        assert!(!after.control_granted, "control was never requested");
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_lost_while_listening_ends_the_check_with_what_it_has() {
        let (machine, mut transport, gatt, report) =
            simulated(Profile::FullControl, Profile::FullControl.config());
        let dropper = Arc::clone(&machine);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            dropper.drop_link();
        });
        let done = inspect(
            &mut transport,
            &gatt,
            report,
            &mut Abort::never(),
            &mut |_| {},
        )
        .await;
        assert!(done.facts.link_lost);
        assert_eq!(done.report.listen.ended_by, "disconnected");
        let assessment = assess(&done.facts);
        // The features were read before the link dropped: the verdict stands, with a note.
        assert_eq!(assessment.verdict, Verdict::ShouldWork);
        assert!(assessment.notes.iter().any(|n| n.contains("link")));
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_ends_the_task_without_a_result() {
        let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (handle, abort) = Abort::new();
        let task = tokio::spawn(run_simulated(
            Profile::FullControl,
            Profile::FullControl.config(),
            7,
            abort,
            events,
        ));
        tokio::time::sleep(Duration::from_secs(3)).await;
        handle.abort();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("ends at once")
            .expect("no panic");
        let mut last = None;
        while let Ok(event) = rx.try_recv() {
            last = Some(event);
        }
        // The task still reports what it has; the driver drops it by its generation.
        assert!(matches!(
            last,
            Some(Event::Check(7, Input::CheckDone(done))) if done.report.listen.ended_by == "interrupted"
        ));
    }
}
