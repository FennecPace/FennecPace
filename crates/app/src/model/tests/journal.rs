//! The session log seen from the model: what the journal notes, that it is inert when off,
//! that it never changes what the app does, and that nothing in it can reach the belt.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};

use fennecpace_core::session::{RunId, UnixMillis};
use fennecpace_scan::runlog::{
    IntentSource, LinkEvent, Record, RunEvent, RunKind, RunLogWriter, TxOp,
};
use fennecpace_sim::SimConfig;

use super::{Rig, model_sources, secs};
use crate::model::saved::{Learned, SavedDevice, SavedDevices};
use crate::model::settings::Settings;
use crate::model::view::{LogStatus, RunMode, View};
use crate::model::{App, Command, Found, FoundKind, Input, ScanFailure, SimOp, UiIntent};
use crate::runlog::{Msg, Shared, Sink, Tap, writer};

const WITH_LOG: &str = "simulated-treadmill,run-log";
const WITHOUT_LOG: &str = "simulated-treadmill";

/// Settings with recording switched on and a cap that allows the reference workout.
fn recording() -> Settings {
    Settings {
        cap_speed: 1800,
        record_logs: true,
        ..Settings::default()
    }
}

/// A tap whose records pile up in a channel the test reads.
fn capture() -> (Tap, Receiver<Msg>) {
    let (records, incoming) = sync_channel(200_000);
    let mut sink = Some(Sink {
        records,
        shared: Arc::new(Shared::default()),
        done: None,
    });
    (Tap::new(Box::new(move || sink.take())), incoming)
}

fn records(incoming: &Receiver<Msg>) -> Vec<(i64, Record)> {
    incoming
        .try_iter()
        .filter_map(|msg| match msg {
            Msg::Record { t_ms, record } => Some((t_ms, record)),
            Msg::Flush(_) | Msg::End { .. } => None,
        })
        .collect()
}

/// A workout with a ramp, a request above the cap, a link drop and restore, the reconnect
/// confirmation and a Stop.
fn scenario(rig: &mut Rig) {
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(40));
    // Above the cap of 18 km/h: clamped, and ramped.
    rig.ui(UiIntent::RequestSpeed(2500));
    rig.advance(secs(12));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-300)));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(2));
    assert!(rig.view().notices.reconnect.visible);
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(20));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(40));
    assert_eq!(rig.view().run.mode, RunMode::None, "the run ended");
}

/// What must not depend on the log: the model's view without the parts that say whether the
/// log is on.
fn comparable(rig: &Rig) -> View {
    let mut view = rig.app.view();
    view.troubleshooting = Default::default();
    for feature in &mut view.settings.developer_features {
        if feature.key == "run-log" {
            feature.enabled = false;
        }
    }
    // Every run has a new random id.
    for run in &mut view.history.runs {
        run.id.clear();
    }
    view
}

/// A `Write` that fails after `left` bytes.
struct Failing {
    left: usize,
}

impl std::io::Write for Failing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > self.left {
            return Err(std::io::Error::other("disk full"));
        }
        self.left -= buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Safety: a log that is off, on, full, slow, dead or failing never changes what is written
/// to the treadmill, what the driver is told to do, or what the user sees.
#[test]
fn the_same_session_is_identical_with_the_log_off_on_and_failing() {
    type MakeTap = Box<dyn FnOnce() -> Tap>;
    let ways: Vec<(&str, &str, bool, MakeTap)> = vec![
        ("feature off", WITHOUT_LOG, true, Box::new(Tap::inert)),
        ("setting off", WITH_LOG, false, Box::new(|| capture().0)),
        (
            "on",
            WITH_LOG,
            true,
            Box::new(|| {
                // The receiver must outlive the tap: it is leaked into the closure.
                let (tap, incoming) = capture();
                std::mem::forget(incoming);
                tap
            }),
        ),
        (
            "on, channel always full",
            WITH_LOG,
            true,
            Box::new(|| {
                let mut kept = Vec::new();
                Tap::new(Box::new(move || {
                    let (records, incoming) = sync_channel(0);
                    kept.push(incoming);
                    Some(Sink {
                        records,
                        shared: Arc::new(Shared::default()),
                        done: None,
                    })
                }))
            }),
        ),
        (
            "on, writer dead",
            WITH_LOG,
            true,
            Box::new(|| {
                Tap::new(Box::new(|| {
                    let (records, incoming) = sync_channel(8);
                    drop(incoming);
                    Some(Sink {
                        records,
                        shared: Arc::new(Shared::default()),
                        done: None,
                    })
                }))
            }),
        ),
        (
            "on, writer cannot start",
            WITH_LOG,
            true,
            Box::new(|| Tap::new(Box::new(|| None))),
        ),
        (
            "on, I/O error after 2000 bytes",
            WITH_LOG,
            true,
            Box::new(|| {
                Tap::new(Box::new(|| {
                    let (records, incoming) = sync_channel(64);
                    let shared = Arc::new(Shared::default());
                    let theirs = Arc::clone(&shared);
                    std::thread::spawn(move || {
                        let log = RunLogWriter::new(Failing { left: 2000 });
                        writer::pump(&incoming, log, &theirs);
                    });
                    Some(Sink {
                        records,
                        shared,
                        done: None,
                    })
                }))
            }),
        ),
    ];
    let mut reference: Option<(Vec<_>, Vec<Command>, View)> = None;
    for (name, env, record, tap) in ways {
        let settings = Settings {
            record_logs: record,
            ..recording()
        };
        let mut rig = Rig::with(settings, Some(env), SimConfig::full_control());
        rig.tap = tap();
        scenario(&mut rig);
        let commands: Vec<Command> = rig
            .commands
            .iter()
            .map(|command| match command {
                // The stored settings differ in the switch itself, nothing else.
                Command::SaveSettings(s) => Command::SaveSettings(Settings {
                    record_logs: true,
                    ..s.clone()
                }),
                // Every run has a new random id.
                Command::SaveRun(run) => {
                    let mut run = run.clone();
                    run.info.id = RunId::from_u128(1);
                    Command::SaveRun(run)
                }
                Command::KeepRun(run) => {
                    let mut run = run.clone();
                    run.info.id = RunId::from_u128(1);
                    Command::KeepRun(run)
                }
                Command::ForgetKeptRun(_) => Command::ForgetKeptRun(RunId::from_u128(1)),
                other => other.clone(),
            })
            .collect();
        let outcome = (rig.writes.clone(), commands, comparable(&rig));
        assert!(
            outcome.0.len() > 20,
            "{name}: the session wrote to the belt"
        );
        match &reference {
            None => reference = Some(outcome),
            Some(reference) => {
                assert_eq!(outcome.0, reference.0, "{name}: control point writes");
                assert_eq!(outcome.1, reference.1, "{name}: commands");
                assert_eq!(outcome.2, reference.2, "{name}: final view");
            }
        }
    }
}

#[test]
fn a_session_is_recorded_while_the_switch_is_on_and_nothing_while_it_is_off() {
    // Switched on by its one switch, no environment override needed.
    let mut rig = Rig::with(
        Settings::default(),
        Some(WITHOUT_LOG),
        SimConfig::full_control(),
    );
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.ui(UiIntent::SetRecordLogs(true));
    assert!(rig.app.settings().record_logs);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(800));
    rig.advance(secs(5));
    assert!(rig.app.recording());
    assert!(!records(&incoming).is_empty());
    let view = rig.view();
    assert_eq!(view.troubleshooting.status, LogStatus::Recording);
    assert!(view.troubleshooting.enabled);
    assert!(view.troubleshooting.recording);

    // Switched off by its one switch, with the feature kept on by the environment: nothing
    // is noted, started or shown.
    let mut rig = Rig::with(recording(), Some(WITH_LOG), SimConfig::full_control());
    rig.ui(UiIntent::SetRecordLogs(false));
    let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&started);
    rig.tap = Tap::new(Box::new(move || {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        None
    }));
    assert!(!rig.app.settings().record_logs);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(800));
    rig.advance(secs(5));
    assert!(!rig.app.recording());
    assert!(rig.app.take_notes().is_empty());
    assert_eq!(started.load(std::sync::atomic::Ordering::Relaxed), 0);
    let view = rig.view();
    assert_eq!(view.troubleshooting.status, LogStatus::Off, "no chip");
    assert!(view.troubleshooting.enabled, "the section is offered");
    assert!(!view.troubleshooting.recording);
}

#[test]
fn the_setting_alone_records_nothing_without_the_feature() {
    // The choice on, the flag stored off: only a hand-edited file holds this, as the one
    // switch moves both together.
    let settings = Settings {
        features_off: vec!["run-log".to_owned()],
        ..recording()
    };
    let mut rig = Rig::with(settings, Some(WITHOUT_LOG), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    rig.advance(secs(3));
    assert!(!rig.app.recording());
    assert!(records(&incoming).is_empty());
    let view = rig.view();
    assert!(!view.troubleshooting.enabled);
    assert_eq!(view.troubleshooting.status, LogStatus::Off);
    let row = view
        .settings
        .developer_features
        .iter()
        .find(|f| f.key == "run-log");
    assert!(!row.expect("listed under Developer").enabled);
    // The debug export is always offered: settings and the last check, no log.
    rig.ui(UiIntent::ExportDebug);
    let (_, info, _) = rig.debug_exports.last().cloned().expect("exported");
    assert!(info.contains("\"recording\": false"), "{info}");
}

#[test]
fn the_one_session_log_switch_sets_flag_and_choice_together() {
    let mut rig = Rig::with(
        Settings::default(),
        Some(WITHOUT_LOG),
        SimConfig::full_control(),
    );
    rig.ui(UiIntent::SetFeature("run-log".to_owned(), true));
    assert!(rig.app.recording());
    rig.ui(UiIntent::SetFeature("run-log".to_owned(), false));
    assert!(!rig.app.recording(), "one switch, no second one");
    assert!(!rig.app.settings().record_logs);
    assert_eq!(rig.app.settings().features_off, ["run-log"]);
    assert!(rig.app.settings().features.is_empty());
    let row = rig.view().settings.developer_features;
    assert!(row.iter().any(|f| f.key == "run-log" && !f.enabled));
    rig.ui(UiIntent::SetFeature("run-log".to_owned(), true));
    assert!(rig.app.recording());
    assert!(rig.app.settings().record_logs);
    assert!(rig.app.settings().features.is_empty());
    assert!(rig.app.settings().features_off.is_empty());
    let row = rig.view().settings.developer_features;
    assert!(row.iter().any(|f| f.key == "run-log" && f.enabled));
    // With the environment override the flag stays on; the switch still governs.
    let mut rig = Rig::with(
        Settings::default(),
        Some(WITH_LOG),
        SimConfig::full_control(),
    );
    rig.ui(UiIntent::SetRecordLogs(false));
    assert!(!rig.app.settings().record_logs);
    assert!(matches!(
        rig.commands.last(),
        Some(Command::SaveSettings(s)) if !s.record_logs
    ));
    assert!(!rig.app.recording());
    assert!(!rig.view().troubleshooting.recording);
    rig.ui(UiIntent::SetRecordLogs(true));
    assert!(rig.app.settings().record_logs);
    assert!(rig.app.recording());
    assert!(rig.view().troubleshooting.recording);
}

#[test]
fn a_simulator_session_gives_a_complete_log() {
    let mut rig = Rig::with(recording(), Some(WITH_LOG), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    scenario(&mut rig);
    let log = records(&incoming);
    assert_eq!(rig.tap.dropped(), 0);
    assert!(matches!(log[0].1, Record::LogStart(_)), "{:?}", log[0]);
    assert!(
        log.windows(2).all(|pair| pair[0].0 <= pair[1].0),
        "time never runs back"
    );

    // Every write has its result, and then the machine's answer or a failed command.
    let mut writes = 0;
    for (at, (_, record)) in log.iter().enumerate() {
        let Record::Tx(tx) = record else { continue };
        if tx.op != TxOp::Write {
            continue;
        }
        writes += 1;
        assert!(tx.hex.is_some() && tx.decoded.is_some(), "{tx:?}");
        let rest = &log[at + 1..];
        let result = rest.iter().position(
            |(_, r)| matches!(r, Record::TxResult(result) if result.op == TxOp::Write && result.id == tx.id),
        );
        let result = result.unwrap_or_else(|| panic!("no tx_result for {tx:?}"));
        let next_write = rest
            .iter()
            .position(|(_, r)| matches!(r, Record::Tx(next) if next.op == TxOp::Write))
            .unwrap_or(rest.len());
        assert!(result < next_write, "one command in flight: {tx:?}");
        let answered = rest[..next_write].iter().any(|(_, r)| match r {
            Record::Rx(rx) => rx.char == "0x2ad9",
            Record::CommandFailed(_) => true,
            _ => false,
        });
        assert!(answered, "no answer and no command_failed for {tx:?}");
    }
    assert_eq!(
        writes,
        rig.writes.len(),
        "every write that went out is in the log"
    );

    let has = |f: &dyn Fn(&Record) -> bool| log.iter().any(|(_, r)| f(r));
    assert!(has(
        &|r| matches!(r, Record::Context(c) if c.machine.is_some()
        && c.settings.as_ref().is_some_and(|s| s.max_speed_raw == 1800)
        && c.flags.iter().any(|f| f == "run-log"))
    ));
    assert!(has(
        &|r| matches!(r, Record::Context(c) if c.run.as_ref().is_some_and(|run| {
            run.kind == RunKind::Workout
                && run.workout.as_ref().is_some_and(|w| w.name == "Anaerobic intervals" && !w.steps.is_empty())
        }))
    ));
    for event in [
        LinkEvent::Connecting,
        LinkEvent::Up,
        LinkEvent::Connected,
        LinkEvent::Lost,
        LinkEvent::Down,
        LinkEvent::Backoff,
        LinkEvent::ConfirmOffer,
    ] {
        assert!(
            has(&|r| matches!(r, Record::Link(l) if l.event == event)),
            "{event:?}"
        );
    }
    for source in [IntentSource::User, IntentSource::Workout] {
        assert!(
            has(
                &|r| matches!(r, Record::Intent(i) if i.source == source && i.intent == "set_speed")
            ),
            "{source:?}"
        );
    }
    assert!(has(
        &|r| matches!(r, Record::Intent(i) if i.intent == "confirm_reconnect" && i.value_raw == Some(1))
    ));
    assert!(has(
        &|r| matches!(r, Record::Intent(i) if i.intent == "stop" && i.source == IntentSource::User)
    ));
    assert!(has(&|r| matches!(r, Record::Resolved(x)
        if x.requested_raw == 2500 && x.target_raw == 1800 && x.adjustment == "user_cap")));
    assert!(has(&|r| matches!(r, Record::Target(_))));
    assert!(has(&|r| matches!(r, Record::Step(s) if s.index == 0)));
    for state in ["down", "awaiting_confirmation", "open"] {
        assert!(
            has(&|r| matches!(r, Record::Gate(g) if g.state == state)),
            "{state}"
        );
    }
    assert!(has(
        &|r| matches!(r, Record::Stop(s) if s.cause == "user" && s.kind == "in_progress")
    ));
    assert!(has(
        &|r| matches!(r, Record::Run(run) if run.event == RunEvent::Start && run.kind == RunKind::Workout)
    ));
    assert!(has(&|r| matches!(r, Record::Run(run)
        if run.event == RunEvent::End && run.reason.as_deref() == Some("stopped"))));
    let samples = log
        .iter()
        .filter(|(_, r)| matches!(r, Record::Sample(_)))
        .count();
    // About one a second over two minutes of session.
    assert!((100..=125).contains(&samples), "{samples}");
    assert!(has(
        &|r| matches!(r, Record::Sample(s) if s.phase == "running" && s.timers_running && s.speed_raw.is_some())
    ));
    assert!(has(
        &|r| matches!(r, Record::Sample(s) if s.phase == "link_lost")
    ));
    assert!(has(
        &|r| matches!(r, Record::Rx(rx) if rx.char == "0x2acd" && rx.decoded.is_some())
    ));
}

/// Every speed target written to the link is a `ramp_step` with the goal, in the order of
/// the writes; a Stop's ramp down is marked as stopping.
#[test]
fn every_written_speed_target_is_a_ramp_step_with_its_goal() {
    let mut rig = Rig::with(recording(), Some(WITH_LOG), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(30));
    let climbed = records(&incoming);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    let stopped: Vec<_> = records(&incoming)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::RampStep(step) => Some(step),
            _ => None,
        })
        .collect();
    // The Stop ramps down to the gentle stop speed, every step marked as stopping.
    assert!(stopped.len() > 2, "{stopped:?}");
    assert!(
        stopped
            .iter()
            .all(|s| s.stopping && s.goal_raw == Some(300) && s.written_raw < 1200),
        "{stopped:?}"
    );
    assert_eq!(stopped.last().map(|s| s.written_raw), Some(300));
    let log = climbed;
    let written: Vec<i32> = log
        .iter()
        .filter_map(|(_, r)| match r {
            Record::Tx(tx) if tx.op == TxOp::Write => tx.decoded.as_ref().and_then(|d| {
                (d["request"] == "set_target_speed")
                    .then(|| i32::try_from(d["target_speed_raw"].as_i64()?).ok())
                    .flatten()
            }),
            _ => None,
        })
        .collect();
    let steps: Vec<_> = log
        .iter()
        .filter_map(|(_, r)| match r {
            Record::RampStep(step) => Some(step.clone()),
            _ => None,
        })
        .collect();
    assert!(written.len() > 2, "a ramp, not one jump: {written:?}");
    assert_eq!(
        steps.iter().map(|s| s.written_raw).collect::<Vec<_>>(),
        written
    );
    assert!(steps.iter().all(|s| !s.stopping));
    let last = steps.last().expect("steps");
    assert_eq!((last.written_raw, last.goal_raw), (1200, Some(1200)));
    assert!(
        steps
            .iter()
            .any(|s| s.goal_raw == Some(1200) && s.written_raw < 1200),
        "the goal stands while the ramp climbs"
    );
}

/// After a reconnect: a refused write is a `gate_answer` with the gate's reason, and the
/// writes of the confirmation are noted as let through by it.
#[test]
fn the_gate_answers_after_a_reconnect_are_noted() {
    let mut rig = Rig::with(recording(), Some(WITH_LOG), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(20));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::RequestSpeed(800));
    // Somebody changes the speed meanwhile, so the run does not carry on by itself.
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(2));
    assert!(rig.view().notices.reconnect.visible);
    rig.ui(UiIntent::RequestSpeed(900));
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(10));
    let answers: Vec<_> = records(&incoming)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::GateAnswer(answer) => Some(answer),
            _ => None,
        })
        .collect();
    let has =
        |answer: &str, path: &str| answers.iter().any(|a| a.answer == answer && a.path == path);
    assert!(has("refused", "link_down"), "{answers:?}");
    assert!(has("refused", "awaiting_confirmation"), "{answers:?}");
    assert!(
        answers.iter().any(|a| a.answer == "permitted"
            && a.path == "confirmation"
            && a.value_raw == Some(900)),
        "{answers:?}"
    );
    assert!(
        !has("permitted", "reduction"),
        "no Stop, no reduction: {answers:?}"
    );
}

/// A Stop held during a link loss: latched with its expiry, carried out after the reconnect
/// with the time waited and the time left, and its write before the confirmation noted as
/// let through by the reduce-only path.
#[test]
fn the_latched_stop_timer_and_its_reduction_are_noted() {
    let mut rig = Rig::with(recording(), Some(WITH_LOG), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(4));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(20));
    let log = records(&incoming);
    let stops: Vec<_> = log
        .iter()
        .filter_map(|(_, r)| match r {
            Record::Stop(stop) => Some(stop.clone()),
            _ => None,
        })
        .collect();
    let latched = stops
        .iter()
        .find(|s| s.kind == "latched")
        .unwrap_or_else(|| panic!("{stops:?}"));
    assert_eq!(latched.expires_in_ms, Some(60_000));
    let carried = stops
        .iter()
        .find(|s| s.kind == "in_progress" && s.waited_ms.is_some())
        .unwrap_or_else(|| panic!("{stops:?}"));
    let waited = carried.waited_ms.expect("waited");
    // Latched for the 4 s of the loss and part of the reconnect.
    assert!((4_000..=8_000).contains(&waited), "{carried:?}");
    assert_eq!(carried.left_ms, Some(60_000 - waited));
    assert!(
        log.iter().any(|(_, r)| matches!(r, Record::GateAnswer(a)
            if a.answer == "permitted" && a.path == "reduction"
                && a.request.as_deref() == Some("stop"))),
        "{:?}",
        log.iter()
            .filter(|(_, r)| matches!(r, Record::GateAnswer(_)))
            .collect::<Vec<_>>()
    );
}

/// A Stop that waits out its expiry is noted with the whole time waited and no time left.
#[test]
fn an_expired_latched_stop_notes_the_time_waited() {
    let mut rig = Rig::with(recording(), Some(WITH_LOG), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(1));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(70));
    let stops: Vec<_> = records(&incoming)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Stop(stop) => Some(stop),
            _ => None,
        })
        .collect();
    let expired = stops
        .iter()
        .find(|s| s.kind == "expired")
        .unwrap_or_else(|| panic!("{stops:?}"));
    let waited = expired.waited_ms.expect("waited");
    assert!((60_000..=61_000).contains(&waited), "{expired:?}");
    assert_eq!(expired.left_ms, None);
}

#[test]
fn a_deck_not_set_level_after_the_stop_is_noted() {
    let mut rig = Rig::with(recording(), Some(WITH_LOG), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    rig.app
        .effect(fennecpace_core::control::belt::Effect::LevelFailed {
            incline: fennecpace_core::units::Incline::ZERO,
            outcome: fennecpace_ftms::session::CommandOutcome::OperationFailed,
        });
    rig.advance(secs(1));
    let noted = records(&incoming).into_iter().any(|(_, record)| {
        matches!(
            record,
            Record::Note(note) if note.text
                == "deck not set level after the stop: incline 0 not confirmed (OperationFailed)"
        )
    });
    assert!(noted);
}

#[test]
fn the_offer_to_level_the_deck_and_its_answer_are_noted() {
    let mut rig = Rig::with(recording(), Some(WITH_LOG), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.ui(UiIntent::RequestIncline(20));
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(5));
    assert!(rig.view().notices.reconnect.stopped);
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(5));
    let records = records(&incoming);
    let position = |pred: &dyn Fn(&Record) -> bool| records.iter().position(|(_, r)| pred(r));
    let offer = position(&|r| {
        matches!(r, Record::Link(l) if l.event == LinkEvent::ConfirmOffer
            && l.detail.as_deref() == Some("offer speed None, incline None, level the deck Some(0)"))
    });
    let answer = position(&|r| {
        matches!(r, Record::Note(note)
            if note.text == "deck after the held stop: level the deck (incline 0)")
    });
    let intent = position(
        &|r| matches!(r, Record::Intent(i) if i.intent == "confirm_reconnect" && i.value_raw == Some(1)),
    );
    let write = position(
        &|r| matches!(r, Record::Tx(tx) if tx.op == TxOp::Write && tx.hex.as_deref() == Some("030000")),
    );
    // In this order: offered, answered, and only then written.
    assert!(offer.is_some() && offer < answer, "{offer:?} {answer:?}");
    assert!(
        answer < intent && intent < write,
        "{answer:?} {intent:?} {write:?}"
    );
}

#[test]
fn the_check_is_named_as_a_source_and_a_connect_changes_no_caps() {
    let mut rig = Rig::with(
        Settings {
            // Above the simulated machine's 20 km/h: the cap stays the user's, so connecting
            // hands the belt controller no new caps.
            cap_speed: 2500,
            ..recording()
        },
        Some(WITH_LOG),
        SimConfig::full_control(),
    );
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    let log = records(&incoming);
    assert!(
        !log.iter()
            .any(|(_, r)| matches!(r, Record::Intent(i) if i.intent == "set_caps"))
    );
    // The control test of the check: its script asks, and its run is a run of its own kind.
    let mut rig = Rig::with(
        recording(),
        Some("simulated-treadmill,run-log,machine-check"),
        SimConfig::full_control(),
    );
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.ui(UiIntent::CheckDevice("simulator".to_owned()));
    rig.finish_check();
    rig.ui(UiIntent::StartControlTest);
    rig.advance(secs(1));
    rig.ui(UiIntent::ConfirmControlTest);
    for _ in 0..1800 {
        if rig.view().check.test_done {
            break;
        }
        rig.advance(std::time::Duration::from_millis(100));
    }
    assert!(rig.view().check.test_done);
    let log = records(&incoming);
    let has = |f: &dyn Fn(&Record) -> bool| log.iter().any(|(_, r)| f(r));
    assert!(has(&|r| matches!(r, Record::Intent(i)
        if i.intent == "set_speed" && i.source == IntentSource::Check)));
    assert!(has(&|r| matches!(r, Record::Intent(i)
        if i.intent == "stop" && i.source == IntentSource::Check)));
    assert!(has(&|r| matches!(r, Record::Run(run)
        if run.event == RunEvent::Start && run.kind == RunKind::Check)));
    assert!(!has(
        &|r| matches!(r, Record::Intent(i) if i.source == IntentSource::User
        && (i.intent == "set_speed" || i.intent == "stop"))
    ));
}

const ID: &str = "AA:BB:CC:DD:EE:FF";

fn spellings() -> [String; 6] {
    [
        ID.to_owned(),
        ID.replace(':', "-"),
        ID.replace(':', "_"),
        ID.to_lowercase(),
        ID.to_lowercase().replace(':', "-"),
        ID.to_lowercase().replace(':', "_"),
    ]
}

fn assert_no_id(text: &str, what: &str) {
    for spelling in spellings() {
        assert!(!text.contains(&spelling), "{what} holds {spelling}: {text}");
    }
}

#[test]
fn no_address_or_device_id_reaches_the_log_and_the_name_stays() {
    let mut rig = Rig::with(
        Settings {
            hr_sensor: Some(ID.to_owned()),
            ..recording()
        },
        Some(WITH_LOG),
        SimConfig::full_control(),
    );
    let (tap, incoming) = capture();
    rig.tap = tap;
    let [colon, dash, underscore, ..] = spellings();
    let error = format!(
        "connect to {colon} failed: /org/bluez/hci0/dev_{underscore} gone ({dash}), \
         id={}",
        ID.replace(':', "")
    );
    rig.input(Input::ScanResult(vec![
        Found {
            id: ID.to_owned(),
            kind: FoundKind::Treadmill,
            name: Some("Runner T9".to_owned()),
            rssi: Some(-60),
        },
        Found {
            id: format!("hr-{dash}"),
            kind: FoundKind::HeartRateSensor,
            name: Some("Strap 7".to_owned()),
            rssi: None,
        },
    ]));
    rig.ui(UiIntent::Connect(ID.to_owned()));
    rig.input(Input::ConnectFailed(error.clone()));
    rig.ui(UiIntent::Connect(format!("hr-{dash}")));
    rig.input(Input::SensorConnectFailed(error.clone()));
    rig.input(Input::ScanFailed(ScanFailure::Unavailable(error.clone())));
    rig.input(Input::CheckFailed(error));
    rig.advance(secs(2));
    let log = records(&incoming);
    assert!(log.len() > 6, "{log:?}");
    let mut text = String::new();
    for (t_ms, record) in &log {
        let mut out = RunLogWriter::new(Vec::new());
        out.write(*t_ms, record);
        text.push_str(&String::from_utf8(out.into_inner()).unwrap());
    }
    assert_no_id(&text, "the log");
    assert!(!text.contains(&ID.replace(':', "")), "{text}");
    assert!(
        text.contains("redacted"),
        "the errors are in, scrubbed: {text}"
    );
    assert!(text.contains("Runner T9"), "the treadmill's name stays");
    assert!(text.contains("Strap 7"), "the sensor's name stays");
    assert!(
        text.contains("\"count\":2"),
        "the scan is a count, not a list"
    );
}

#[test]
fn debug_info_holds_no_device_id() {
    let saved = SavedDevices::from_list(vec![
        SavedDevice {
            id: ID.to_owned(),
            kind: FoundKind::Treadmill,
            name: "Runner T9".to_owned(),
            last_used: UnixMillis(5),
            learned: Learned::default(),
        },
        SavedDevice {
            id: format!("hci0/dev_{}", ID.replace(':', "_")),
            kind: FoundKind::HeartRateSensor,
            name: "Strap 7".to_owned(),
            last_used: UnixMillis(4),
            learned: Learned {
                location: Some(1),
                ..Learned::default()
            },
        },
    ]);
    let settings = Settings {
        hr_sensor: Some(ID.replace(':', "-")),
        ..recording()
    };
    let app = App::new(super::agreed(settings), Some(WITH_LOG)).with_saved_devices(saved);
    let info = app.debug_info();
    assert_no_id(&info, "info.json");
    let value: serde_json::Value = serde_json::from_str(&info).unwrap();
    assert_eq!(value["format"], "fennecpace-debug-info");
    assert_eq!(value["app-version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["os"], std::env::consts::OS);
    assert!(value["settings"].get("hr-sensor").is_none());
    assert_eq!(value["settings"]["hr-sensor-stored"], true);
    assert_eq!(value["settings"]["cap-speed"], 1800);
    assert_eq!(
        value["settings"]["voice-messages"]["treadmill-changes"],
        false
    );
    assert_eq!(value["recording"], true);
    assert!(
        value["features-on"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "run-log")
    );
    let devices = value["saved-devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0]["kind"], "treadmill");
    assert_eq!(devices[0]["name"], "Runner T9");
    assert!(devices[0].get("id").is_none());
    assert_eq!(devices[1]["body-sensor-location"], 1);
}

#[test]
fn export_works_with_recording_off_and_carries_the_check_report() {
    let mut rig = Rig::with(
        Settings::default(),
        Some("simulated-treadmill,run-log,machine-check"),
        SimConfig::full_control(),
    );
    rig.ui(UiIntent::SetRecordLogs(false));
    assert!(!rig.app.recording());
    rig.ui(UiIntent::ExportDebug);
    let (name, info, report) = rig.debug_exports.last().cloned().unwrap();
    // The rig's clock has not ticked: the stamp is the epoch.
    assert_eq!(name, "fennecpace-debug-19700101-000000.zip");
    assert!(info.contains("\"recording\": false"));
    assert_eq!(report, None, "no check was run");
    let view = rig.view().troubleshooting;
    assert!(view.export_ok && !view.exporting);
    assert_eq!(view.export_message, format!("Saved as /somewhere/{name}"));

    // After a check, its report goes along, also once the check screen is closed.
    rig.ui(UiIntent::CheckDevice("simulator".to_owned()));
    rig.finish_check();
    rig.ui(UiIntent::CloseCheck);
    rig.ui(UiIntent::ExportDebug);
    let (name, _, report) = rig.debug_exports.last().cloned().unwrap();
    assert!(
        name.starts_with("fennecpace-debug-2026") && name.ends_with(".zip"),
        "{name}"
    );
    let report = report.expect("the check report");
    assert!(report.contains("\"redacted\""), "it is the redacted report");
    // The check's own export was not answered by this one.
    assert!(rig.exports.is_empty());
    assert!(!rig.view().check.export_ok);
}

#[test]
fn a_failed_export_is_shown_and_can_be_retried() {
    let mut rig = Rig::with(
        Settings::default(),
        Some(WITH_LOG),
        SimConfig::full_control(),
    );
    rig.export_error = Some(format!("no room on {ID}"));
    rig.ui(UiIntent::ExportDebug);
    let view = rig.view().troubleshooting;
    assert!(!view.export_ok && !view.exporting);
    assert!(
        view.export_message
            .starts_with("The debug info could not be written: no room on"),
        "{}",
        view.export_message
    );
    assert_no_id(&view.export_message, "the message");
    rig.export_error = None;
    rig.ui(UiIntent::ExportDebug);
    assert_eq!(rig.debug_exports.len(), 2);
    let view = rig.view().troubleshooting;
    assert!(view.export_ok);
    assert!(view.export_message.starts_with("Saved as"));
}

#[test]
fn a_second_export_waits_for_the_first_and_a_stray_answer_is_ignored() {
    let mut app = App::new(super::agreed(Settings::default()), Some(WITH_LOG));
    // Nothing was asked: an answer changes nothing.
    app.handle(Input::DebugExported(Ok("stray".to_owned())));
    assert_eq!(app.view().troubleshooting.export_message, "");
    let first = app.handle(Input::Ui(UiIntent::ExportDebug));
    assert!(matches!(first.as_slice(), [Command::ExportDebug { .. }]));
    assert!(app.view().troubleshooting.exporting);
    assert!(app.handle(Input::Ui(UiIntent::ExportDebug)).is_empty());
    // The check's export answer is not this export's.
    app.handle(Input::Exported(Ok("the check's".to_owned())));
    assert!(app.view().troubleshooting.exporting);
    app.handle(Input::DebugExported(Ok("done".to_owned())));
    assert_eq!(app.view().troubleshooting.export_message, "done");
}

#[test]
fn notes_nobody_takes_are_bounded_and_the_loss_is_counted() {
    let mut app = App::new(super::agreed(recording()), Some(WITH_LOG));
    for _ in 0..crate::model::journal::MAX_NOTES + 50 {
        app.handle(Input::ScanResult(Vec::new()));
    }
    let notes = app.take_notes();
    assert_eq!(notes.len(), crate::model::journal::MAX_NOTES);
    app.handle(Input::ScanResult(Vec::new()));
    let notes = app.take_notes();
    // The context and the gate came first; 50 scan results and what else did not fit.
    assert!(
        matches!(notes.first(), Some(Record::Gap(gap)) if gap.dropped >= 50),
        "{notes:?}"
    );
}

/// Safety tripwire: the journal and the log tap hold nothing that could reach the control
/// point, and the model only ever lends them shared references.
#[test]
fn the_session_log_only_observes() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![src.join("model").join("journal.rs")];
    for entry in std::fs::read_dir(src.join("runlog")).expect("runlog readable") {
        let path = entry.expect("entry").path();
        let tests = path.file_stem().is_some_and(|n| n == "tests");
        if !tests && path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
    assert!(files.len() >= 4, "{files:?}");
    // Split so that this file does not hold them either.
    let forbidden = [
        ["fe", "ed("].concat(),
        ["bel", "t."].concat(),
        ["Intent::S", "et"].concat(),
        ["Comm", "and::"].concat(),
        ["oper", "ations"].concat(),
        ["Trans", "port"].concat(),
        ["Action::W", "rite"].concat(),
    ];
    for path in &files {
        let text = std::fs::read_to_string(path).expect("readable");
        for word in &forbidden {
            assert!(!text.contains(word), "{} holds {word:?}", path.display());
        }
    }

    // Every call into the journal from the model passes `&` arguments only. The notes of the
    // device transfer are left out: `Journal::transfer` takes one text and nothing else.
    let model: String = model_sources()
        .into_iter()
        .filter(|(path, _)| !path.ends_with("journal.rs"))
        .map(|(_, text)| text)
        .collect();
    let mut calls = 0;
    for (at, _) in model.match_indices("journal") {
        let rest = model[at + "journal".len()..].trim_start();
        let Some(rest) = rest.strip_prefix('.') else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let Some(arguments) = rest[name.len()..].strip_prefix('(') else {
            continue;
        };
        if name == "transfer" {
            continue;
        }
        calls += 1;
        let mut depth = 0_i32;
        let mut argument = String::new();
        let mut list = Vec::new();
        for c in arguments.chars() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' if depth == 0 => break,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    list.push(std::mem::take(&mut argument));
                    continue;
                }
                _ => {}
            }
            argument.push(c);
        }
        list.push(argument);
        for argument in list.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
            assert!(
                argument.starts_with('&') && !argument.starts_with("&mut"),
                "journal.{name}(..) is handed `{argument}`"
            );
        }
    }
    assert!(calls >= 14, "the journal's call sites were found: {calls}");
}

#[test]
fn the_debug_info_is_saved_where_the_dialog_says_and_a_cancel_says_nothing() {
    let mut rig = Rig::with(
        Settings::default(),
        Some(WITH_LOG),
        SimConfig::full_control(),
    );
    rig.export_later = true;
    rig.ui(UiIntent::ExportDebug);
    rig.input(Input::DebugExported(Ok(
        "Saved as /chosen/debug.zip".to_owned()
    )));
    let view = rig.view().troubleshooting;
    assert!(view.export_ok && !view.exporting);
    assert_eq!(view.export_message, "Saved as /chosen/debug.zip");
    rig.ui(UiIntent::ExportDebug);
    assert!(rig.view().troubleshooting.exporting);
    rig.input(Input::ExportCancelled(crate::export::FileKind::DebugInfo));
    let view = rig.view().troubleshooting;
    assert!(!view.exporting && view.export_message.is_empty());
    rig.ui(UiIntent::ExportDebug);
    rig.input(Input::DebugExported(Ok(
        "Saved as /home/me/Documents/d.zip".to_owned(),
    )));
    assert_eq!(
        rig.view().troubleshooting.export_message,
        "Saved as /home/me/Documents/d.zip"
    );
}
