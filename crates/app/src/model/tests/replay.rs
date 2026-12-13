//! The app against a replayed session log: a session recorded on the simulator through
//! [`Rig`] is played back by `fennecpace_replay::ReplayTreadmill`, and the app, given the same
//! inputs, must write the same bytes and note the same decisions.
//!
//! The replay is a fake machine for tests only: the app has it as a dev-dependency, and no
//! screen or driver path can reach it.
//!
//! To replay a tester's log file:
//!
//! ```text
//! FENNECPACE_REPLAY_LOG=/path/to/fennecpace-log-….jsonl \
//!     cargo test -p fennecpace replay_a_log_file -- --ignored --nocapture
//! ```

use std::collections::VecDeque;
use std::pin::pin;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_core::session::UnixMillis;
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_ftms::session::{Action, Characteristic, GattFailure};
use fennecpace_ftms::transport::{Transport, TransportError};
use fennecpace_replay::{Divergence, ReplayError, ReplayLink, ReplayTreadmill, TxOp};
use fennecpace_scan::runlog::{
    CommandFailed, Entry, LinkEvent, Record, RunLogReader, RunLogWriter,
};
use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::settings::Settings;
use crate::model::view::RunMode;
use crate::model::{App, Command, DeviceId, GattResult, Input, ScanFailure, SimOp, UiIntent};
use crate::runlog::{Msg, Shared, Sink, Tap};

const FLAGS: &str = "simulated-treadmill,run-log";

/// Same as the rig's step, so the inputs line up.
const STEP: Duration = Duration::from_millis(100);

fn poll_once<F: Future>(future: F) -> Poll<F::Output> {
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

/// The settings of the recorded session: recording on, a cap of 18 km/h.
fn settings() -> Settings {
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

fn records(incoming: &Receiver<Msg>) -> Vec<Entry> {
    incoming
        .try_iter()
        .filter_map(|msg| match msg {
            Msg::Record { t_ms, record } => Some(Entry { t_ms, record }),
            Msg::Flush(_) | Msg::End { .. } => None,
        })
        .collect()
}

/// The log as a file holds it, ended at `end_ms`.
fn file_text(entries: &[Entry], end_ms: i64) -> Vec<u8> {
    let mut writer = RunLogWriter::new(Vec::new());
    for entry in entries {
        let _ = writer.write(entry.t_ms, &entry.record);
    }
    assert!(writer.finish(end_ms, "app_exit"));
    writer.into_inner()
}

/// The two ways to drive the app the scenario needs.
trait Drive {
    fn ui(&mut self, intent: UiIntent);
    fn advance(&mut self, span: Duration);
}

impl Drive for Rig {
    fn ui(&mut self, intent: UiIntent) {
        Rig::ui(self, intent);
    }

    fn advance(&mut self, span: Duration) {
        Rig::advance(self, span);
    }
}

/// The app wired to a replayed log, the way [`Rig`] wires it to the simulator: same order of
/// inputs, same clock steps. Console actions (`UiIntent::Sim`) reach nothing: the log plays
/// the machine.
struct Replay {
    app: App,
    machine: ReplayTreadmill,
    link: Option<ReplayLink>,
    tap: Tap,
    now: Duration,
    /// Every control point write that went out, raw.
    writes: Vec<Vec<u8>>,
}

impl Drive for Replay {
    fn ui(&mut self, intent: UiIntent) {
        self.input(Input::Ui(intent));
    }

    fn advance(&mut self, span: Duration) {
        let mut left = span;
        while !left.is_zero() {
            let d = left.min(STEP);
            left = left.saturating_sub(d);
            self.machine.advance(d);
            self.now = self.now.saturating_add(d);
            // Where the rig hands over the simulator's snapshot, the machine's news come in.
            let news = self.notifications();
            self.inputs(news);
            let now = UnixMillis(1_796_774_400_000 + u64::try_from(self.now.as_millis()).unwrap());
            self.input(Input::Tick { elapsed: d, now });
        }
    }
}

impl Replay {
    fn new(settings: Settings, env: &str, machine: ReplayTreadmill) -> (Self, Receiver<Msg>) {
        let (tap, incoming) = capture();
        let replay = Self {
            app: App::new(super::agreed(settings), Some(env)),
            machine,
            link: None,
            tap,
            now: Duration::ZERO,
            writes: Vec::new(),
        };
        (replay, incoming)
    }

    fn log_ms(&self) -> i64 {
        i64::try_from(self.now.as_millis()).unwrap()
    }

    fn input(&mut self, input: Input) {
        self.inputs(vec![input]);
    }

    fn inputs(&mut self, inputs: Vec<Input>) {
        let mut queue = VecDeque::from(inputs);
        while let Some(input) = queue.pop_front() {
            let log_ms = self.log_ms();
            self.tap.input(log_ms, &input);
            let commands = self.app.handle(input);
            self.tap
                .notes(log_ms, self.app.recording(), self.app.take_notes());
            for command in commands {
                queue.extend(self.perform(command));
            }
            if queue.is_empty() {
                queue.extend(self.notifications());
            }
        }
    }

    fn perform(&mut self, command: Command) -> Vec<Input> {
        match command {
            Command::Gatt(action) => vec![self.gatt(action)],
            Command::Connect(DeviceId::Simulator | DeviceId::Ble(_)) => {
                match self.machine.connect() {
                    Ok(link) => {
                        self.link = Some(link);
                        vec![Input::LinkUp]
                    }
                    Err(refused) => vec![Input::ConnectFailed(refused.to_string())],
                }
            }
            Command::Disconnect => match self.link.take() {
                Some(mut link) => {
                    let _ = poll_once(link.disconnect());
                    vec![Input::LinkDown]
                }
                None => Vec::new(),
            },
            Command::StartScan => vec![Input::ScanFailed(ScanFailure::NoAdapter)],
            Command::ConnectSensor(_) => {
                vec![Input::SensorConnectFailed(
                    "no sensor in a replay".to_owned(),
                )]
            }
            // Console actions, storage, sounds, exports: nothing the replayed machine does.
            _ => Vec::new(),
        }
    }

    fn gatt(&mut self, action: Action) -> Input {
        self.tap.op(
            self.log_ms(),
            &crate::driver::log_op(&action),
            self.link.is_some(),
        );
        let failure = |poll: Poll<Result<(), TransportError>>| match poll {
            Poll::Ready(result) => result.map_err(|e| GattFailure::from(&e)),
            // A recorded timeout never completes: the driver's own timeout ends it.
            Poll::Pending => Err(GattFailure::Timeout),
        };
        let Some(link) = self.link.as_mut() else {
            return match action {
                Action::Subscribe(characteristic) => Input::Gatt(GattResult::Subscribed {
                    characteristic,
                    result: Err(GattFailure::Disconnected),
                }),
                Action::Read(characteristic) => Input::Gatt(GattResult::Read {
                    characteristic,
                    result: Err(GattFailure::Disconnected),
                }),
                Action::Write { id, .. } => Input::Gatt(GattResult::Written {
                    id,
                    result: Err(GattFailure::Disconnected),
                }),
            };
        };
        match action {
            Action::Subscribe(characteristic) => Input::Gatt(GattResult::Subscribed {
                characteristic,
                result: failure(poll_once(link.subscribe(characteristic.uuid()))),
            }),
            Action::Read(characteristic) => Input::Gatt(GattResult::Read {
                characteristic,
                result: match poll_once(link.read(characteristic.uuid())) {
                    Poll::Ready(result) => result.map_err(|e| GattFailure::from(&e)),
                    Poll::Pending => Err(GattFailure::Timeout),
                },
            }),
            Action::Write { id, value } => {
                let result = failure(poll_once(
                    link.write(Characteristic::ControlPoint.uuid(), &value),
                ));
                if result.is_ok() {
                    self.writes.push(value);
                }
                Input::Gatt(GattResult::Written { id, result })
            }
        }
    }

    fn notifications(&mut self) -> Vec<Input> {
        let mut inputs = Vec::new();
        while let Some(link) = self.link.as_mut() {
            match poll_once(link.next_notification()) {
                Poll::Ready(Ok(n)) => inputs.push(Input::Notification {
                    characteristic: n.characteristic,
                    value: n.value,
                }),
                Poll::Ready(Err(_)) => {
                    self.link = None;
                    inputs.push(Input::LinkDown);
                }
                Poll::Pending => break,
            }
        }
        inputs
    }
}

/// Connects, starts the belt from the console, starts the first template workout and lets
/// it ramp for 40 s.
fn workout(app: &mut impl Drive) {
    app.ui(UiIntent::ConnectSimulator);
    app.advance(Duration::from_millis(500));
    app.ui(UiIntent::Sim(SimOp::StartBelt));
    app.advance(secs(2));
    app.ui(UiIntent::ShowTemplates(true));
    app.ui(UiIntent::SelectWorkout(0));
    app.ui(UiIntent::StartSelected);
    app.ui(UiIntent::ConfirmStart);
    app.advance(secs(40));
}

/// A workout with a ramp, an incline, a request above the cap (clamped to 18 km/h), a link
/// drop and restore with the reconnect confirmation, and a Stop. `incline` is the one input
/// a test changes.
fn scenario(app: &mut impl Drive, incline: i32) {
    workout(app);
    app.ui(UiIntent::RequestIncline(incline));
    app.advance(secs(6));
    app.ui(UiIntent::RequestSpeed(2500));
    app.advance(secs(12));
    app.ui(UiIntent::Sim(SimOp::DropLink));
    app.advance(secs(5));
    app.ui(UiIntent::Sim(SimOp::RestoreLink));
    app.advance(secs(2));
    app.ui(UiIntent::SendAndResume);
    app.advance(secs(20));
    app.ui(UiIntent::Stop);
    app.advance(secs(40));
}

/// The recorded session: the rig's writes, the log as a file, and the log's entries.
struct Recording {
    writes: Vec<Request>,
    file: Vec<u8>,
    entries: Vec<Entry>,
}

fn record() -> Recording {
    let mut rig = Rig::with(settings(), Some(FLAGS), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    scenario(&mut rig, 20);
    assert_eq!(rig.view().run.mode, RunMode::None, "the run ended");
    assert_eq!(rig.tap.dropped(), 0);
    let entries = records(&incoming);
    let end = rig.log_ms();
    Recording {
        writes: rig.writes.clone(),
        file: file_text(&entries, end),
        entries,
    }
}

fn replay_of(file: &[u8], incline: i32) -> (Replay, Vec<Entry>) {
    let machine = ReplayTreadmill::from_reader(file).expect("a replayable log");
    let (mut replay, incoming) = Replay::new(settings(), FLAGS, machine);
    scenario(&mut replay, incline);
    let entries = records(&incoming);
    (replay, entries)
}

/// What the app decided: the journal's decision records with their times. Samples, raw
/// traffic and the context are left out.
fn decisions(entries: &[Entry]) -> Vec<(i64, Record)> {
    entries
        .iter()
        .filter(|e| {
            matches!(
                e.record,
                Record::Intent(_)
                    | Record::Resolved(_)
                    | Record::Refused(_)
                    | Record::Target(_)
                    | Record::CommandFailed(_)
                    | Record::Gate(_)
                    | Record::Stop(_)
                    | Record::Step(_)
                    | Record::Run(_)
                    | Record::Link(_)
            )
        })
        .map(|e| (e.t_ms, e.record.clone()))
        .collect()
}

/// Asserts two decision lists are equal, naming the first place they part.
///
/// One allowance, the replay's stated limit: the recorded link drop came from a console
/// action *after* the app's clock tick of that millisecond, and the replay plays a drop once
/// its clock has passed the recorded time. So what the app notes on noticing the drop is
/// stamped one rig step later; the records themselves and everything after are the same.
fn assert_same(got: &[(i64, Record)], want: &[(i64, Record)]) {
    let drops: Vec<i64> = want
        .iter()
        .filter(|(_, r)| matches!(r, Record::Link(l) if l.event == LinkEvent::Down))
        .map(|(t, _)| *t)
        .collect();
    let same = |(a, b): (&(i64, Record), &(i64, Record))| {
        a.1 == b.1
            && (a.0 == b.0
                || (drops.contains(&b.0) && a.0 == b.0 + i64::try_from(STEP.as_millis()).unwrap()))
    };
    let at = got
        .iter()
        .zip(want)
        .position(|pair| !same(pair))
        .unwrap_or(got.len().min(want.len()));
    assert!(
        got.len() == want.len() && at == got.len(),
        "decisions part at {at} of {} / {}:\nreplay:   {:?}\nrecorded: {:?}",
        got.len(),
        want.len(),
        got.get(at..(at + 4).min(got.len())),
        want.get(at..(at + 4).min(want.len())),
    );
}

fn decoded(writes: &[Vec<u8>]) -> Vec<Request> {
    writes
        .iter()
        .map(|w| Request::decode(w).expect("a valid request"))
        .collect()
}

#[test]
fn a_replayed_session_writes_the_same_and_decides_the_same() {
    let recording = record();
    assert!(recording.writes.len() > 20, "the session wrote to the belt");
    let recorded = decisions(&recording.entries);
    for event in [LinkEvent::Lost, LinkEvent::Down, LinkEvent::ConfirmOffer] {
        assert!(
            recorded
                .iter()
                .any(|(_, r)| matches!(r, Record::Link(l) if l.event == event)),
            "the recording has {event:?}"
        );
    }

    let (replay, entries) = replay_of(&recording.file, 20);
    assert_eq!(replay.machine.divergences(), []);
    assert_eq!(decoded(&replay.writes), recording.writes);
    assert_same(&decisions(&entries), &recorded);
    assert_eq!(
        replay.machine.links_left(),
        0,
        "both recorded links were played"
    );
}

/// When the recorded session wrote `hex`.
fn written_at(entries: &[Entry], hex: &str) -> Vec<i64> {
    entries
        .iter()
        .filter_map(|e| match &e.record {
            Record::Tx(tx) if tx.hex.as_deref() == Some(hex) => Some(e.t_ms),
            _ => None,
        })
        .collect()
}

#[test]
fn a_different_target_is_exactly_the_expected_divergences() {
    let recording = record();
    let (replay, entries) = replay_of(&recording.file, 30);
    // 2 % was written twice: when asked for, and again when the run resumed after the
    // reconnect. 3 % goes out at both places instead.
    let at = written_at(&recording.entries, "031400");
    assert_eq!(at.len(), 2, "{at:?}");
    let expected: Vec<Divergence> = at
        .iter()
        .map(|&t_ms| Divergence {
            t_ms,
            op: TxOp::Write,
            characteristic: Characteristic::ControlPoint.uuid(),
            expected_hex: Some("031400".to_owned()),
            got_hex: Some("031e00".to_owned()),
        })
        .collect();
    assert_eq!(replay.machine.divergences(), expected);
    // Answered as recorded, the app goes on as before: only what names the incline differs.
    let got = decisions(&entries);
    let want = decisions(&recording.entries);
    assert_eq!(got.len(), want.len());
    let changed: Vec<_> = got.iter().zip(&want).filter(|(a, b)| a.1 != b.1).collect();
    assert!(!changed.is_empty());
    assert!(
        changed.iter().all(|(a, _)| match &a.1 {
            Record::Intent(i) => i.value_raw == Some(30),
            Record::Resolved(r) => r.target_raw == 30,
            Record::Target(t) => t.target_raw == 30,
            Record::Link(l) => l.detail.as_deref().is_some_and(|d| d.contains("Some(30)")),
            _ => false,
        }),
        "{changed:?}"
    );
}

#[test]
fn a_write_the_log_has_no_answer_for_times_out() {
    let recording = record();
    // The log without the incline: its writes, their results and the machine's answers.
    let ids: Vec<u64> = recording
        .entries
        .iter()
        .filter_map(|e| match &e.record {
            Record::Tx(tx) if tx.hex.as_deref().is_some_and(|h| h.starts_with("03")) => Some(tx.id),
            _ => None,
        })
        .collect();
    assert!(!ids.is_empty());
    let without: Vec<Entry> = recording
        .entries
        .iter()
        .filter(|e| match &e.record {
            Record::Tx(tx) => !ids.contains(&tx.id),
            Record::TxResult(result) => !ids.contains(&result.id),
            Record::Rx(rx) => !(rx.char == "0x2ad9" && rx.hex.starts_with("8003")),
            _ => true,
        })
        .cloned()
        .collect();
    let machine = ReplayTreadmill::from_entries(without).unwrap();
    let (mut replay, incoming) = Replay::new(settings(), FLAGS, machine);
    workout(&mut replay);
    assert_eq!(replay.machine.divergences(), []);
    replay.ui(UiIntent::RequestIncline(20));
    replay.advance(secs(6));
    let asked = written_at(&recording.entries, "031400")[0];
    assert_eq!(
        replay.machine.divergences(),
        [Divergence {
            t_ms: asked,
            op: TxOp::Write,
            characteristic: Characteristic::ControlPoint.uuid(),
            expected_hex: None,
            got_hex: Some("031400".to_owned()),
        }]
    );
    // The write itself went out; no answer came, and the command timed out after 5 s.
    assert_eq!(replay.writes.last(), Some(&vec![0x03, 0x14, 0x00]));
    let failed: Vec<(i64, CommandFailed)> = records(&incoming)
        .into_iter()
        .filter_map(|e| match e.record {
            Record::CommandFailed(failed) => Some((e.t_ms, failed)),
            _ => None,
        })
        .collect();
    assert!(
        matches!(
            failed.as_slice(),
            [(t_ms, CommandFailed { failure, .. })] if failure == "Timeout" && *t_ms == asked + 5000
        ),
        "{failed:?}"
    );
}

#[test]
fn a_torn_last_line_ends_the_replay_at_the_last_whole_record() {
    let recording = record();
    let file = &recording.file[..recording.file.len() - 5];
    let mut reader = RunLogReader::new(file);
    assert!(reader.by_ref().all(|e| e.is_ok()));
    assert!(reader.truncated());
    let last = recording.entries.last().unwrap().t_ms;
    let (replay, entries) = replay_of(file, 20);
    assert_eq!(replay.machine.divergences(), []);
    let got = decisions(&entries);
    let want = decisions(&recording.entries);
    assert_same(&got[..want.len()], &want);
    // `log_end` is lost: the last whole record ends the log, and the link with it.
    let rest = &got[want.len()..];
    assert!(
        matches!(rest, [(t_ms, Record::Link(l)), ..] if l.event == LinkEvent::Down && *t_ms > last),
        "{rest:?}"
    );
}

#[test]
fn a_log_switched_on_mid_session_is_refused() {
    let off = Settings {
        record_logs: false,
        ..settings()
    };
    let mut rig = Rig::with(off, Some(FLAGS), SimConfig::full_control());
    let (tap, incoming) = capture();
    rig.tap = tap;
    rig.connect();
    rig.ui(UiIntent::SetRecordLogs(true));
    rig.advance(secs(5));
    let entries = records(&incoming);
    assert!(!entries.is_empty());
    let error = ReplayTreadmill::from_entries(entries).unwrap_err();
    assert!(matches!(error, ReplayError::MidSession { .. }), "{error}");
}

#[test]
fn an_empty_log_is_refused() {
    let error = ReplayTreadmill::from_entries(Vec::new()).unwrap_err();
    assert!(matches!(error, ReplayError::Empty), "{error}");
}

/// Replays the file named by `FENNECPACE_REPLAY_LOG` with the settings it records, connects
/// once and lets the log run to its end, then prints the divergences and what the app
/// decided. The user's taps are not replayed: the log has their intents, not the screens.
#[test]
#[ignore = "needs FENNECPACE_REPLAY_LOG pointing at a session log"]
fn replay_a_log_file() {
    let path = std::env::var_os("FENNECPACE_REPLAY_LOG").expect("FENNECPACE_REPLAY_LOG");
    let text = std::fs::read(&path).expect("the log file");
    let mut reader = RunLogReader::new(&text[..]);
    let entries: Vec<Entry> = reader.by_ref().filter_map(Result::ok).collect();
    let span = entries.iter().map(|e| e.t_ms).max().unwrap_or(0)
        - entries.iter().map(|e| e.t_ms).min().unwrap_or(0);
    let mut settings = settings();
    let mut flags = FLAGS.to_owned();
    if let Some(context) = entries.iter().find_map(|e| match &e.record {
        Record::Context(c) if c.settings.is_some() => Some(c.clone()),
        _ => None,
    }) {
        if let Some(s) = context.settings {
            settings.cap_speed = s.max_speed_raw;
            settings.cap_incline = s.max_incline_raw;
            settings.ramp_rate = s.ramp_raw_per_s;
            settings.gentle_stop = s.gentle_stop_raw > 0;
        }
        flags = context.flags.join(",");
    }
    let machine = ReplayTreadmill::from_entries(entries.clone()).unwrap_or_else(|e| panic!("{e}"));
    let (mut replay, incoming) = Replay::new(settings, &flags, machine);
    replay.ui(UiIntent::ConnectSimulator);
    replay.advance(Duration::from_millis(
        u64::try_from(span.max(0)).unwrap_or(0) + 1000,
    ));
    println!(
        "truncated: {}, skipped types: {}",
        reader.truncated(),
        reader.skipped()
    );
    for divergence in replay.machine.divergences() {
        println!("divergence {divergence}");
    }
    for (t_ms, record) in decisions(&records(&incoming)) {
        println!("{t_ms:>8} {record:?}");
    }
}
