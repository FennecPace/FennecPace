//! Whole sessions against the simulator on a paused tokio clock: a 15 s wait takes no real time.
//!
//! A test drives the session like an operator: lines go into the engine's stdin channel, the
//! simulator's console and a fault-injecting transport wrapper are poked between them, and the
//! assertions read the JSON Lines log, the human output and the simulator state.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fennecpace_ftms::session::Characteristic;
use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use fennecpace_scan::abort::{Abort, AbortHandle};
use fennecpace_scan::report::StepError;
use fennecpace_scan::sim::SimTransport;
use fennecpace_sim::{BeltState, SimConfig, SimulatedTreadmill};
use serde_json::Value;
use tokio::sync::mpsc::{self, UnboundedSender};

use crate::consent::{BeltConsent, RawConsent};
use crate::engine::{End, Engine, Operator, Settings};
use crate::log::Log;

const CP: u128 = Characteristic::ControlPoint.uuid();
const TD: u128 = Characteristic::TreadmillData.uuid();

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl SharedBuf {
    fn text(&self) -> String {
        self.0
            .lock()
            .map(|v| String::from_utf8_lossy(&v).into_owned())
            .unwrap_or_default()
    }
}

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut v) = self.0.lock() {
            v.extend_from_slice(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Faults {
    mute_data: AtomicBool,
    corrupt_data: AtomicBool,
    fail_writes: AtomicBool,
}

/// Records control point writes (attempts) and injects faults.
struct Probe<T> {
    inner: T,
    faults: Arc<Faults>,
    writes: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl<T: Transport + Send> Transport for Probe<T> {
    async fn read(&mut self, c: u128) -> Result<Vec<u8>, TransportError> {
        self.inner.read(c).await
    }

    async fn write(&mut self, c: u128, value: &[u8]) -> Result<(), TransportError> {
        if c == CP {
            if let Ok(mut w) = self.writes.lock() {
                w.push(value.to_vec());
            }
            if self.faults.fail_writes.load(Ordering::SeqCst) {
                return Err(TransportError::Backend("injected write failure".into()));
            }
        }
        self.inner.write(c, value).await
    }

    async fn subscribe(&mut self, c: u128) -> Result<(), TransportError> {
        self.inner.subscribe(c).await
    }

    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        loop {
            let n = self.inner.next_notification().await?;
            if n.characteristic == TD && self.faults.mute_data.load(Ordering::SeqCst) {
                continue;
            }
            if n.characteristic == TD && self.faults.corrupt_data.load(Ordering::SeqCst) {
                // Flags announce more fields than the packet holds.
                return Ok(Notification {
                    characteristic: TD,
                    value: vec![0x04, 0x00, 0x10],
                });
            }
            return Ok(n);
        }
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        self.inner.disconnect().await
    }
}

/// What a test driver can do while the session runs.
struct Ctl {
    tx: Option<UnboundedSender<String>>,
    sim: Arc<SimulatedTreadmill>,
    faults: Arc<Faults>,
    abort: AbortHandle,
}

impl Ctl {
    fn line(&self, line: &str) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(line.to_owned());
        }
    }

    /// Types the lines one after the other. `wait <s>` is not typed: the operator waits that
    /// long before the next line (a typed line would cut a running command short).
    async fn play(&self, lines: &[&str]) {
        for l in lines {
            match l.strip_prefix("wait ").and_then(|s| s.parse::<u64>().ok()) {
                Some(s) => secs(s).await,
                None => self.line(l),
            }
        }
    }

    /// Closes standard input.
    fn close(&mut self) {
        self.tx = None;
    }

    /// Keeps standard input open until the session ends by itself.
    async fn hold(self) {
        std::future::pending::<()>().await;
    }
}

async fn secs(s: u64) {
    tokio::time::sleep(Duration::from_secs(s)).await;
}

struct Opts {
    config: SimConfig,
    raw: bool,
    max_speed: u16,
    max_incline: i16,
    script: Option<Vec<&'static str>>,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            config: SimConfig::full_control(),
            raw: false,
            max_speed: 600,
            max_incline: 30,
            script: None,
        }
    }
}

struct Run {
    end: End,
    out: String,
    log: Vec<Value>,
    log_text: String,
    writes: Vec<Vec<u8>>,
    sim: Arc<SimulatedTreadmill>,
}

impl Run {
    fn of_type(&self, kind: &str) -> Vec<&Value> {
        self.log.iter().filter(|r| r["type"] == kind).collect()
    }

    fn has(&self, kind: &str, pred: impl Fn(&Value) -> bool) -> bool {
        self.of_type(kind).into_iter().any(pred)
    }

    fn stop_outcome(&self) -> String {
        self.of_type("stop_sequence")
            .first()
            .and_then(|r| r["outcome"].as_str())
            .unwrap_or_default()
            .to_owned()
    }

    /// Speed values written, in order.
    fn speed_writes(&self) -> Vec<u16> {
        self.writes
            .iter()
            .filter_map(|w| match w.as_slice() {
                [0x02, lo, hi] => Some(u16::from_le_bytes([*lo, *hi])),
                _ => None,
            })
            .collect()
    }
}

async fn session<F, Fut>(opts: Opts, driver: F) -> Run
where
    F: FnOnce(Ctl) -> Fut,
    Fut: Future<Output = ()>,
{
    let sim = Arc::new(SimulatedTreadmill::new(opts.config));
    let faults = Arc::new(Faults::default());
    let writes = Arc::new(Mutex::new(Vec::new()));
    let transport = Probe {
        inner: SimTransport::connect(Arc::clone(&sim)),
        faults: Arc::clone(&faults),
        writes: Arc::clone(&writes),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let (handle, abort) = Abort::new();
    let mut ops = match opts.script {
        Some(lines) => Operator::script(lines.into_iter().map(str::to_owned).collect(), rx),
        None => Operator::interactive(rx),
    };
    let out = SharedBuf::default();
    let log_buf = SharedBuf::default();
    let mut engine = Engine::new(
        transport,
        BeltConsent::granted_for_test(),
        opts.raw.then(RawConsent::granted_for_test),
        Settings {
            max_speed: opts.max_speed,
            max_incline: opts.max_incline,
            watchdog: Duration::from_secs(5),
            response_timeout: Duration::from_secs(5),
        },
        Log::new(Box::new(log_buf.clone())),
        Box::new(out.clone()),
        abort,
        serde_json::json!({ "test": true }),
    );
    let ctl = Ctl {
        tx: Some(tx),
        sim: Arc::clone(&sim),
        faults,
        abort: handle,
    };
    let driver = driver(ctl);
    tokio::pin!(driver);
    let run = engine.run(&mut ops);
    tokio::pin!(run);
    let mut driving = true;
    let end = loop {
        tokio::select! {
            end = &mut run => break end,
            () = &mut driver, if driving => driving = false,
        }
    };
    let log_text = log_buf.text();
    let log: Vec<Value> = log_text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or(Value::Null))
        .collect();
    let writes = writes.lock().map(|w| w.clone()).unwrap_or_default();
    Run {
        end,
        out: out.text(),
        log,
        log_text,
        writes,
        sim,
    }
}

#[tokio::test(start_paused = true)]
async fn the_bluetooth_record_follows_the_end_of_the_session() {
    let sim = Arc::new(SimulatedTreadmill::new(SimConfig::default()));
    let (_tx, rx) = mpsc::unbounded_channel();
    let (_handle, abort) = Abort::new();
    let buf = SharedBuf::default();
    let mut engine = Engine::new(
        SimTransport::connect(Arc::clone(&sim)),
        BeltConsent::granted_for_test(),
        None,
        Settings {
            max_speed: 600,
            max_incline: 30,
            watchdog: Duration::from_secs(5),
            response_timeout: Duration::from_secs(5),
        },
        Log::new(Box::new(buf.clone())),
        Box::new(SharedBuf::default()),
        abort,
        serde_json::json!({}),
    );
    let mut ops = Operator::script(vec!["quit".to_owned()], rx);
    assert_eq!(engine.run(&mut ops).await, End::Quit);
    let (_transport, mut log) = engine.into_parts();
    log.record_bluetooth(
        &[StepError::new("link ended", "device went away")],
        &["connected".to_owned()],
    );
    let records: Vec<Value> = buf
        .text()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or(Value::Null))
        .collect();
    let (end, bluetooth) = (&records[records.len() - 2], &records[records.len() - 1]);
    assert_eq!(end["type"], "session_end");
    assert_eq!(bluetooth["type"], "bluetooth");
    assert_eq!(bluetooth["notes"][0]["step"], "link ended");
    assert_eq!(bluetooth["notes"][0]["message"], "device went away");
    assert_eq!(bluetooth["trace"][0], "connected");
}

/// Starts the belt and lets it come up to the machine minimum.
const START: [&str; 2] = ["start", "wait 3"];

// --- safe layer ------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn safe_speed_within_caps_is_ramped() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["speed 4", "wait 15", "quit"]).await;
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::Quit);
    assert!(r.has("effect", |e| e["effect"] == "SpeedResolved"
        && e["speed"]["target_raw"] == 400
        && e["speed"]["adjustment"].is_null()));
    let speeds = r.speed_writes();
    assert_eq!(speeds.last(), Some(&400), "{speeds:?}");
    // Ramped: several writes, each at most 0.50 km/h above the one before.
    assert!(speeds.len() >= 4, "{speeds:?}");
    assert!(
        speeds.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] <= 50),
        "{speeds:?}"
    );
    assert!(r.has(
        "notification",
        |n| n["decoded"]["instantaneous_speed"]["raw"] == 400
    ));
}

#[tokio::test(start_paused = true)]
async fn speed_above_session_cap_is_clamped_and_reported() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["speed 9", "wait 20", "quit"]).await;
        c.hold().await;
    })
    .await;
    assert!(r.has("effect", |e| e["effect"] == "SpeedResolved"
        && e["speed"]["requested_raw"] == 900
        && e["speed"]["target_raw"] == 600
        && e["speed"]["adjustment"] == "UserCap"));
    assert!(
        r.out.contains("asked 9.00 -> 6.00 km/h (UserCap)"),
        "{}",
        r.out
    );
    let speeds = r.speed_writes();
    assert_eq!(speeds.iter().max(), Some(&600), "{speeds:?}");
}

#[tokio::test(start_paused = true)]
async fn incline_within_and_above_cap() {
    let r = session(Opts::default(), |c| async move {
        c.play(&["incline 2", "wait 6", "incline 5", "wait 3", "quit"])
            .await;
        c.hold().await;
    })
    .await;
    assert!(
        r.writes.contains(&vec![0x03, 0x14, 0x00]),
        "2.0 %: {:02x?}",
        r.writes
    );
    assert!(r.has("effect", |e| e["effect"] == "InclineResolved"
        && e["incline"]["requested_raw"] == 50
        && e["incline"]["target_raw"] == 30
        && e["incline"]["adjustment"] == "UserCap"));
    assert!(
        !r.writes
            .iter()
            .any(|w| matches!(w.as_slice(), [0x03, lo, hi]
        if i16::from_le_bytes([*lo, *hi]) > 30))
    );
}

#[tokio::test(start_paused = true)]
async fn caps_can_be_lowered_not_raised() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["cap speed 7", "cap speed 3", "speed 5", "wait 12", "quit"])
            .await;
        c.hold().await;
    })
    .await;
    assert!(r.has("refused", |e| {
        e["reason"]
            .as_str()
            .is_some_and(|s| s.contains("only be lowered"))
    }));
    assert!(r.has("caps", |e| e["max_speed_raw"] == 300));
    assert_eq!(r.speed_writes().iter().max(), Some(&300));
}

// --- raw layer -------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn raw_without_second_consent_is_refused() {
    let r = session(Opts::default(), |c| async move {
        c.play(&["raw start", "raw hex 07", "wait 1", "quit"]).await;
        c.hold().await;
    })
    .await;
    assert_eq!(r.of_type("raw_refused").len(), 2);
    assert!(r.out.contains("restart with --raw"), "{}", r.out);
    assert!(!r.writes.contains(&vec![0x07]));
}

#[tokio::test(start_paused = true)]
async fn raw_refuses_above_cap_and_above_range() {
    let opts = Opts {
        raw: true,
        max_speed: 2500,
        ..Opts::default()
    };
    let r = session(opts, |c| async move {
        // Cap 25.00 km/h, machine maximum 20.00 km/h.
        c.play(&[
            "raw speed 25.01",
            "raw speed 20.10",
            "raw incline 3.1",
            "quit",
        ])
        .await;
        c.hold().await;
    })
    .await;
    let reasons: Vec<String> = r
        .of_type("raw_refused")
        .iter()
        .filter_map(|e| e["reason"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(reasons.len(), 3, "{reasons:?}");
    assert!(reasons[0].contains("session cap"), "{reasons:?}");
    assert!(reasons[1].contains("machine maximum"), "{reasons:?}");
    assert!(reasons[2].contains("session cap"), "{reasons:?}");
    assert!(r.speed_writes().is_empty());
    assert!(!r.has("cp_write", |e| e["source"] == "raw"));
}

#[tokio::test(start_paused = true)]
async fn raw_hex_is_decoded_and_checked() {
    let opts = Opts {
        raw: true,
        ..Opts::default()
    };
    let r = session(opts, |c| async move {
        // 6.01 km/h: above the cap. Malformed speed: refused. 3.00 km/h: sent.
        c.play(&[
            "raw hex 02 59 02",
            "raw hex 02 2c",
            "raw hex 02 2c 01",
            "wait 1",
        ])
        .await;
        // Unknown op code: needs the word; first declined, then confirmed.
        c.play(&[
            "raw hex 05 64 00",
            "no",
            "raw hex 05 64 00",
            "send",
            "wait 1",
            "quit",
        ])
        .await;
        c.hold().await;
    })
    .await;
    let refused = r.of_type("raw_refused");
    assert_eq!(refused.len(), 3, "{refused:?}");
    assert!(r.has("cp_write", |e| e["source"] == "raw" && e["hex"] == "022c01"));
    assert!(r.has("cp_response", |e| e["source"] == "raw"
        && e["request_op_code"] == "0x02"
        && e["result"] == "success"));
    assert!(!r.writes.contains(&vec![0x02, 0x59, 0x02]));
    assert_eq!(
        r.writes.iter().filter(|w| w.first() == Some(&0x05)).count(),
        1
    );
    assert!(r.has("confirmation", |e| e["confirmed"] == true));
    assert!(r.has("confirmation", |e| e["confirmed"] == false));
    // The machine refuses 0x05 on a treadmill; the answer is logged.
    assert!(r.has("cp_response", |e| e["request_op_code"] == "0x05"));
    // The accepted raw speed was passed on to the controller.
    assert!(r.has("controller_sync", |e| e["status_hex"] == "052c01"));
}

#[tokio::test(start_paused = true)]
async fn raw_start_and_stop_answer() {
    let opts = Opts {
        raw: true,
        ..Opts::default()
    };
    let r = session(opts, |c| async move {
        c.play(&["raw start", "wait 2", "raw stop", "wait 2", "quit"])
            .await;
        c.hold().await;
    })
    .await;
    for op in ["0x07", "0x08"] {
        assert!(r.has("cp_response", |e| e["source"] == "raw"
            && e["request_op_code"] == op
            && e["result"] == "success"
            && e["latency_ms"].is_u64()));
    }
}

// --- exit paths, each with the stop sequence -------------------------------------------------

fn assert_stopped_by_machine(r: &Run) {
    assert_eq!(r.stop_outcome(), "machine_stop_confirmed", "{}", r.out);
    assert_eq!(
        r.writes.last(),
        Some(&vec![0x08, 0x01]),
        "{:02x?}",
        r.writes
    );
    assert_eq!(r.sim.state().belt, BeltState::Stopped);
    assert!(r.has("session_end", |e| e["stop_outcome"]
        == "machine_stop_confirmed"));
}

#[tokio::test(start_paused = true)]
async fn quit_stops_the_belt() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["speed 3", "wait 8", "quit"]).await;
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::Quit);
    assert_stopped_by_machine(&r);
}

#[tokio::test(start_paused = true)]
async fn end_of_input_stops_the_belt() {
    let r = session(Opts::default(), |mut c| async move {
        c.play(&START).await;
        c.play(&["speed 3", "wait 8"]).await;
        c.close();
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::EndOfInput);
    assert_stopped_by_machine(&r);
}

#[tokio::test(start_paused = true)]
async fn ctrl_c_stops_the_belt() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["speed 3"]).await;
        secs(10).await;
        // What the binary's Ctrl-C handler does.
        c.abort.abort();
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::Interrupted);
    assert_eq!(r.end.exit_code(), 130);
    assert_stopped_by_machine(&r);
}

#[tokio::test(start_paused = true)]
async fn ctrl_c_during_an_experiment_stops_the_belt() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["ramp-test 2 5"]).await;
        secs(8).await;
        c.abort.abort();
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::Interrupted);
    assert!(r.has("experiment", |e| e["kind"] == "ramp_test"
        && e["error"].is_string()));
    assert_stopped_by_machine(&r);
}

#[tokio::test(start_paused = true)]
async fn transport_error_stops_and_falls_back_to_the_console() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        secs(5).await;
        c.faults.fail_writes.store(true, Ordering::SeqCst);
        c.line("speed 3");
        c.hold().await;
    })
    .await;
    assert!(matches!(r.end, End::TransportError(_)), "{:?}", r.end);
    assert_eq!(r.end.exit_code(), 1);
    // The Stop was attempted; it failed too, so the operator is sent to the console.
    assert!(r.writes.contains(&vec![0x08, 0x01]), "{:02x?}", r.writes);
    assert_eq!(r.stop_outcome(), "stop_on_console");
    assert!(r.out.contains("STOP THE BELT ON THE CONSOLE"), "{}", r.out);
}

#[tokio::test(start_paused = true)]
async fn watchdog_fires_and_stops() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["speed 3"]).await;
        secs(8).await;
        c.faults.mute_data.store(true, Ordering::SeqCst);
        c.hold().await;
    })
    .await;
    let End::Watchdog { silent_ms } = r.end else {
        unreachable!("{:?}", r.end)
    };
    assert!((5000..6000).contains(&silent_ms), "{silent_ms}");
    assert!(r.has("watchdog", |e| e["silent_ms"].is_u64()));
    assert!(r.out.contains("WATCHDOG"), "{}", r.out);
    assert_stopped_by_machine(&r);
}

#[tokio::test(start_paused = true)]
async fn undecodable_data_stops() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["speed 3", "wait 6"]).await;
        c.faults.corrupt_data.store(true, Ordering::SeqCst);
        c.hold().await;
    })
    .await;
    assert!(
        matches!(&r.end, End::Unparseable(e) if e.contains("Treadmill Data")),
        "{:?}",
        r.end
    );
    assert!(r.has("notification", |e| e["hex"] == "040010"
        && e["decode_error"].is_string()));
    assert_stopped_by_machine(&r);
}

#[tokio::test(start_paused = true)]
async fn watchdog_stays_quiet_while_nothing_is_active() {
    let r = session(Opts::default(), |c| async move {
        c.faults.mute_data.store(true, Ordering::SeqCst);
        c.play(&["wait 20", "quit"]).await;
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::Quit);
    assert!(r.of_type("watchdog").is_empty());
}

#[tokio::test(start_paused = true)]
async fn link_loss_sends_nothing_more() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["speed 5"]).await;
        secs(6).await;
        c.sim.drop_link();
        secs(1).await;
        c.play(&["speed 4", "raw start", "quit"]).await;
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::LinkLost);
    assert_eq!(r.stop_outcome(), "link_lost");
    assert!(r.out.contains("LINK LOST"), "{}", r.out);
    let lost_at = r
        .log
        .iter()
        .position(|e| e["type"] == "link_lost")
        .unwrap_or(usize::MAX);
    assert!(lost_at < r.log.len());
    assert!(
        !r.log.iter().skip(lost_at).any(|e| e["type"] == "cp_write"),
        "a write after the link was lost"
    );
    assert!(!r.sim.state().connected);
}

// --- experiments -----------------------------------------------------------------------------

fn ramp_record(r: &Run) -> Value {
    r.of_type("experiment")
        .into_iter()
        .find(|e| e["kind"] == "ramp_test")
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test(start_paused = true)]
async fn ramp_test_raw_measures_the_machine_acceleration() {
    let opts = Opts {
        raw: true,
        ..Opts::default()
    };
    let r = session(opts, |c| async move {
        c.play(&START).await;
        c.play(&["ramp-test 2 5", "wait 60", "quit"]).await;
        c.hold().await;
    })
    .await;
    let e = ramp_record(&r);
    assert_eq!(e["method"], "raw_jump", "{e}");
    // The simulator accelerates at 1.00 km/h per s and slows at 1.50 km/h per s, and reports
    // once a second: 3 s up and 2 s down, plus up to one report interval.
    let there = e["there"]["time_ms"].as_u64().unwrap_or_default();
    let back = e["back"]["time_ms"].as_u64().unwrap_or_default();
    assert!((2500..=4100).contains(&there), "{e}");
    assert!((1500..=3100).contains(&back), "{e}");
    assert!(
        e["there"]["samples"]
            .as_array()
            .is_some_and(|s| s.len() >= 2)
    );
    assert!(
        r.writes.contains(&vec![0x02, 0xf4, 0x01]),
        "one-step raw write to 5.00"
    );
    assert!(
        r.out.contains("ramp-test 2.00 -> 5.00 km/h (raw_jump)"),
        "{}",
        r.out
    );
}

#[tokio::test(start_paused = true)]
async fn ramp_test_safe_includes_the_controller_ramp() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["ramp-test 2 5", "wait 60", "quit"]).await;
        c.hold().await;
    })
    .await;
    let e = ramp_record(&r);
    assert_eq!(e["method"], "safe_ramp", "{e}");
    // 3 km/h in 0.50 km/h steps, one per second: at least 5 s.
    assert!(
        e["there"]["time_ms"].as_u64().is_some_and(|t| t >= 5000),
        "{e}"
    );
    assert_eq!(e["there"]["reached"], true);
}

#[tokio::test(start_paused = true)]
async fn ramp_test_refuses_speeds_above_cap_or_off_grid() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["ramp-test 2 9", "ramp-test 2 2.55", "quit"]).await;
        c.hold().await;
    })
    .await;
    let errors = r
        .of_type("experiment")
        .iter()
        .filter(|e| e["error"].is_string())
        .count();
    assert_eq!(errors, 2);
    assert!(r.speed_writes().is_empty(), "{:?}", r.speed_writes());
}

#[tokio::test(start_paused = true)]
async fn response_test_measures_incline_writes() {
    let r = session(Opts::default(), |c| async move {
        c.play(&["incline 1", "wait 4", "response-test 4", "wait 30", "quit"])
            .await;
        c.hold().await;
    })
    .await;
    let e = r
        .of_type("experiment")
        .into_iter()
        .find(|e| e["kind"] == "response_test")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(e["axis"], "incline", "{e}");
    assert_eq!(e["answered"], 4, "{e}");
    assert_eq!(e["failures"], 0, "{e}");
}

// --- script mode -----------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn script_runs_and_ends_with_the_stop_sequence() {
    let opts = Opts {
        script: Some(vec!["start", "wait 3", "speed 3", "wait 8", "status"]),
        ..Opts::default()
    };
    let r = session(opts, |c| c.hold()).await;
    assert_eq!(r.end, End::EndOfScript);
    assert_eq!(
        r.of_type("command")
            .iter()
            .filter(|e| e["source"] == "script")
            .count(),
        5
    );
    assert!(r.has("status", |e| e["measured"]["speed_raw"].is_u64()));
    assert_stopped_by_machine(&r);
}

#[tokio::test(start_paused = true)]
async fn typing_during_a_script_stops_it() {
    let opts = Opts {
        script: Some(vec!["start", "wait 3", "speed 3", "wait 60", "speed 5"]),
        ..Opts::default()
    };
    let r = session(opts, |c| async move {
        secs(10).await;
        c.line("x");
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::OperatorInterrupt);
    assert!(!r.speed_writes().contains(&500));
    assert_stopped_by_machine(&r);
}

#[test]
fn script_lines_are_checked_up_front() {
    assert_eq!(
        crate::check_script("# probe\nstart\n\nspeed 3\n"),
        Ok(vec!["start".to_owned(), "speed 3".to_owned()])
    );
    let e = crate::check_script("start\nspeed fast\n");
    assert!(e.is_err_and(|e| e.starts_with("2:")));
}

// --- log and parser --------------------------------------------------------------------------

fn is_hex(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len().is_multiple_of(2)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

#[tokio::test(start_paused = true)]
async fn log_records_are_json_with_hex_and_time() {
    let r = session(Opts::default(), |c| async move {
        c.play(&START).await;
        c.play(&["speed 2", "wait 4", "mark checked by hand", "quit"])
            .await;
        c.hold().await;
    })
    .await;
    assert!(!r.log.is_empty());
    let mut last_t = 0;
    for e in &r.log {
        assert!(e.is_object(), "not JSON: {e}");
        let t = e["t_ms"].as_u64().unwrap_or(u64::MAX);
        assert!(t >= last_t && t != u64::MAX, "t_ms not monotonic: {e}");
        last_t = t;
        assert!(e["type"].is_string(), "{e}");
    }
    assert_eq!(
        r.log.first().map(|e| e["type"].clone()),
        Some("session_start".into())
    );
    assert_eq!(
        r.log.last().map(|e| e["type"].clone()),
        Some("session_end".into())
    );
    for kind in ["cp_write", "cp_response", "notification"] {
        let records = r.of_type(kind);
        assert!(!records.is_empty(), "{kind}");
        assert!(records.iter().all(|e| is_hex(&e["hex"])), "{kind}");
    }
    assert!(r.has("cp_write", |e| e["decoded"].is_string()));
    assert!(r.has("mark", |e| e["text"] == "checked by hand"));
    assert!(r.has("connected", |e| e["capabilities"]["control_point"] == true));
}

#[tokio::test(start_paused = true)]
async fn garbage_lines_are_errors_and_nothing_is_sent() {
    let long = format!("speed {}", "9".repeat(400));
    let r = session(Opts::default(), move |c| async move {
        c.play(&[
            "",
            "   ",
            "fly",
            "speed -1",
            "speed NaN",
            "speed 99999999999",
            "speed 3 4",
        ])
        .await;
        c.line(&long);
        c.play(&["raw", "\u{1b}[A", "quit"]).await;
        c.hold().await;
    })
    .await;
    assert_eq!(r.end, End::Quit);
    assert_eq!(r.of_type("command_error").len(), 8);
    // Only the connect sequence's Request Control and the final Stop.
    assert_eq!(
        r.writes,
        vec![vec![0x00], vec![0x08, 0x01]],
        "{:02x?}",
        r.writes
    );
    assert!(r.of_type("command").iter().all(|e| {
        e["line"]
            .as_str()
            .is_some_and(|l| l.len() <= crate::command::MAX_LINE_LEN)
    }));
}

// --- profiles --------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn incline_only_reports_speed_refusal() {
    let opts = Opts {
        config: SimConfig::incline_only(),
        ..Opts::default()
    };
    let r = session(opts, |c| async move {
        c.sim.console_start();
        c.play(&["wait 3", "speed 3", "incline 1", "wait 4", "quit"])
            .await;
        c.hold().await;
    })
    .await;
    assert!(r.has("effect", |e| e["effect"] == "NotWritten"
        && e["detail"].as_str().is_some_and(
            |d| d.contains("SetSpeed") && d.contains("NotSupported")
        )));
    assert!(r.out.contains("not written: SetSpeed"), "{}", r.out);
    assert!(r.speed_writes().is_empty());
    assert!(
        r.writes.contains(&vec![0x03, 0x0a, 0x00]),
        "{:02x?}",
        r.writes
    );
    // Stop is refused by this machine: the operator is sent to the console.
    assert_eq!(r.stop_outcome(), "stop_on_console");
}

#[tokio::test(start_paused = true)]
async fn data_only_listens_but_refuses_control() {
    let opts = Opts {
        config: SimConfig::data_only(),
        raw: true,
        ..Opts::default()
    };
    let r = session(opts, |c| async move {
        c.sim.console_start();
        c.play(&[
            "speed 3",
            "start",
            "raw start",
            "listen 3",
            "wait 4",
            "quit",
        ])
        .await;
        c.hold().await;
    })
    .await;
    assert_eq!(r.of_type("refused").len(), 3);
    assert!(
        r.out.contains("control commands are unavailable"),
        "{}",
        r.out
    );
    assert!(r.writes.is_empty(), "{:02x?}", r.writes);
    assert!(
        r.out
            .lines()
            .filter(|l| l.contains("speed ") && l.starts_with("t="))
            .count()
            >= 2,
        "{}",
        r.out
    );
    assert_eq!(r.end, End::Quit);
}

#[tokio::test(start_paused = true)]
async fn timed_passes_a_result_and_times_out_after_the_operation_timeout() {
    assert!(matches!(
        fennecpace_ble::timed(async { Ok::<u8, TransportError>(7) }).await,
        Ok(7)
    ));
    let started = tokio::time::Instant::now();
    let stuck = fennecpace_ble::timed(std::future::pending::<Result<u8, TransportError>>()).await;
    assert!(
        matches!(&stuck, Err(TransportError::Backend(m)) if m.to_string() == "operation timed out"),
        "{stuck:?}"
    );
    assert_eq!(started.elapsed(), fennecpace_ble::OPERATION_TIMEOUT);
    assert_eq!(fennecpace_ble::OPERATION_TIMEOUT, Duration::from_secs(15));
}

// --- log format --------------------------------------------------------------------------------

/// The app's session log reader reads a whole dev tool log: no errors, the dev tool's own
/// types skipped, the shared `refused` read as such.
#[tokio::test(start_paused = true)]
async fn the_session_log_reader_reads_a_dev_tool_log() {
    use fennecpace_scan::runlog::{Record, RunLogReader};
    let opts = Opts {
        config: SimConfig::data_only(),
        ..Opts::default()
    };
    let r = session(opts, |c| async move {
        c.play(&["speed 3", "mark here", "listen 2", "wait 3", "quit"])
            .await;
        c.hold().await;
    })
    .await;
    let lines = u64::try_from(r.log.len()).unwrap_or(u64::MAX);
    assert!(lines > 3, "{}", r.log_text);
    let mut reader = RunLogReader::new(r.log_text.as_bytes());
    let mut refused = Vec::new();
    let mut other = Vec::new();
    for item in reader.by_ref() {
        match item.map(|entry| entry.record) {
            Ok(Record::Refused(x)) => refused.push(x.reason),
            unexpected => other.push(format!("{unexpected:?}")),
        }
    }
    assert!(other.is_empty(), "{other:?}");
    assert_eq!(refused.len(), 1, "{}", r.log_text);
    assert!(refused[0].contains("control commands are unavailable"));
    assert!(!reader.truncated());
    assert_eq!(reader.skipped() + 1, lines);
}
