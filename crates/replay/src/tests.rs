//! The replay on hand-built logs: setup answers, timing, writes, link events, refusals.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use fennecpace_ftms::uuid::{self, expand};
use fennecpace_scan::runlog::{
    DeviceInfo, DeviceKind, Entry, Link, LinkEvent, LogStart, Note, Record, RunLogWriter, Rx,
    RxSource, Tx, TxOp, TxResult, char_text,
};

use super::*;

const FEATURE: u128 = expand(uuid::FITNESS_MACHINE_FEATURE);
const DATA: u128 = expand(uuid::TREADMILL_DATA);
const STATUS: u128 = expand(uuid::FITNESS_MACHINE_STATUS);
const POINT: u128 = expand(uuid::FITNESS_MACHINE_CONTROL_POINT);
const HR: u128 = expand(uuid::HEART_RATE_MEASUREMENT);

fn poll_once<F: Future>(future: F) -> Poll<F::Output> {
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

fn ready<T>(poll: Poll<T>) -> T {
    match poll {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("did not complete"),
    }
}

/// A log under construction: ids for `tx` are handed out in order.
#[derive(Default)]
struct Log {
    entries: Vec<Entry>,
    id: u64,
}

impl Log {
    fn new() -> Self {
        let mut log = Self::default();
        log.push(
            0,
            Record::LogStart(LogStart::new(1_765_400_000_000, "fennecpace", "0.1.0")),
        );
        log
    }

    fn push(&mut self, t_ms: i64, record: Record) -> &mut Self {
        self.entries.push(Entry { t_ms, record });
        self
    }

    fn link(&mut self, t_ms: i64, event: LinkEvent) -> &mut Self {
        self.push(t_ms, Record::Link(Link::event(event)))
    }

    fn tx(&mut self, t_ms: i64, op: TxOp, characteristic: u128, hex: Option<&str>) -> u64 {
        self.id += 1;
        let id = self.id;
        self.push(
            t_ms,
            Record::Tx(Tx {
                op,
                id,
                char: char_text(characteristic),
                hex: hex.map(str::to_owned),
                decoded: None,
                decode_error: None,
                link: true,
            }),
        );
        id
    }

    fn result(&mut self, t_ms: i64, op: TxOp, id: u64, failure: Option<&str>, hex: Option<&str>) {
        self.push(
            t_ms,
            Record::TxResult(TxResult {
                op,
                id,
                ok: failure.is_none(),
                failure: failure.map(str::to_owned),
                hex: hex.map(str::to_owned),
            }),
        );
    }

    fn subscribe(&mut self, t_ms: i64, characteristic: u128, failure: Option<&str>) -> &mut Self {
        let id = self.tx(t_ms, TxOp::Subscribe, characteristic, None);
        self.result(t_ms, TxOp::Subscribe, id, failure, None);
        self
    }

    fn read(&mut self, t_ms: i64, characteristic: u128, hex: &str) -> &mut Self {
        let id = self.tx(t_ms, TxOp::Read, characteristic, None);
        self.result(t_ms, TxOp::Read, id, None, Some(hex));
        self
    }

    fn rx(&mut self, t_ms: i64, characteristic: u128, hex: &str) -> &mut Self {
        self.rx_from(t_ms, characteristic, hex, RxSource::Treadmill)
    }

    fn rx_from(
        &mut self,
        t_ms: i64,
        characteristic: u128,
        hex: &str,
        source: RxSource,
    ) -> &mut Self {
        self.push(
            t_ms,
            Record::Rx(Rx {
                char: char_text(characteristic),
                hex: hex.to_owned(),
                decoded: None,
                decode_error: None,
                source,
            }),
        )
    }

    /// A control point write with its result and, if given, the machine's answer.
    fn write(
        &mut self,
        t_ms: i64,
        hex: &str,
        failure: Option<&str>,
        answer: Option<(i64, &str)>,
    ) -> &mut Self {
        let id = self.tx(t_ms, TxOp::Write, POINT, Some(hex));
        self.result(t_ms, TxOp::Write, id, failure, None);
        if let Some((at, answer)) = answer {
            self.rx(at, POINT, answer);
        }
        self
    }

    /// Link up at `t_ms` with the usual setup.
    fn up(&mut self, t_ms: i64) -> &mut Self {
        self.link(t_ms, LinkEvent::Up)
            .subscribe(t_ms, DATA, None)
            .subscribe(t_ms, STATUS, None)
            .subscribe(t_ms, POINT, None)
            .read(t_ms, FEATURE, "0c00000003000000")
    }

    fn machine(&self) -> ReplayTreadmill {
        ReplayTreadmill::from_entries(self.entries.clone()).unwrap()
    }

    fn text(&self) -> String {
        let mut writer = RunLogWriter::new(Vec::new());
        for entry in &self.entries {
            let _ = writer.write(entry.t_ms, &entry.record);
        }
        String::from_utf8(writer.into_inner()).unwrap()
    }
}

/// Connects and runs the usual setup as the session does.
fn setup(machine: &ReplayTreadmill) -> ReplayLink {
    let mut link = machine.connect().unwrap();
    for c in [DATA, STATUS, POINT] {
        ready(poll_once(link.subscribe(c))).unwrap();
    }
    assert_eq!(
        ready(poll_once(link.read(FEATURE))).unwrap(),
        [0x0c, 0, 0, 0, 3, 0, 0, 0]
    );
    link
}

fn next(link: &mut ReplayLink) -> Poll<Result<Notification, TransportError>> {
    poll_once(link.next_notification())
}

fn value(poll: Poll<Result<Notification, TransportError>>) -> (u128, Vec<u8>) {
    match poll {
        Poll::Ready(Ok(n)) => (n.characteristic, n.value),
        other => panic!("{other:?}"),
    }
}

fn is_down<T: std::fmt::Debug>(poll: Poll<Result<T, TransportError>>) -> bool {
    matches!(poll, Poll::Ready(Err(TransportError::Disconnected)))
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

// --- refusals ---------------------------------------------------------------------------------

#[test]
fn an_empty_log_is_refused() {
    let error = ReplayTreadmill::from_entries(Vec::new()).unwrap_err();
    assert!(matches!(error, ReplayError::Empty), "{error}");
    let error = ReplayTreadmill::from_reader(&b""[..]).unwrap_err();
    assert!(matches!(error, ReplayError::Empty), "{error}");
}

#[test]
fn a_log_that_starts_mid_session_is_refused() {
    let mut log = Log::new();
    log.rx(40, DATA, "0000").up(100);
    let error = ReplayTreadmill::from_entries(log.entries).unwrap_err();
    assert!(
        matches!(error, ReplayError::MidSession { t_ms: 40 }),
        "{error}"
    );
    assert!(error.to_string().contains("no GATT setup"), "{error}");

    let mut log = Log::new();
    log.write(70, "0208", None, Some((70, "800201")));
    let error = ReplayTreadmill::from_entries(log.entries).unwrap_err();
    assert!(
        matches!(error, ReplayError::MidSession { t_ms: 70 }),
        "{error}"
    );
}

#[test]
fn a_log_without_a_treadmill_link_is_refused() {
    let mut log = Log::new();
    log.push(
        5,
        Record::Note(Note {
            text: "hello".to_owned(),
        }),
    );
    // The sensor's link is not the treadmill's.
    log.push(
        6,
        Record::Link(Link {
            device: Some(DeviceInfo {
                kind: DeviceKind::HeartRateSensor,
                name: None,
                simulated: true,
            }),
            ..Link::event(LinkEvent::Up)
        }),
    );
    log.rx_from(7, HR, "0048", RxSource::Sensor);
    let error = ReplayTreadmill::from_entries(log.entries).unwrap_err();
    assert!(matches!(error, ReplayError::NoLink), "{error}");
}

#[test]
fn a_first_link_without_setup_is_refused() {
    let mut log = Log::new();
    log.link(10, LinkEvent::Up).rx(1010, DATA, "0000");
    let error = ReplayTreadmill::from_entries(log.entries).unwrap_err();
    assert!(
        matches!(error, ReplayError::NoSetup { t_ms: 10 }),
        "{error}"
    );
}

#[test]
fn a_file_that_is_not_a_session_log_is_refused() {
    let text = "{\"format\":\"other\",\"t_ms\":0,\"type\":\"log_start\",\"version\":1}\n";
    let error = ReplayTreadmill::from_reader(text.as_bytes()).unwrap_err();
    assert!(matches!(error, ReplayError::Read(_)), "{error}");
}

// --- reading ----------------------------------------------------------------------------------

#[test]
fn unknown_record_types_and_bad_lines_are_skipped() {
    let mut log = Log::new();
    log.up(0).rx(1000, DATA, "0001");
    let mut text = log.text();
    let lines: Vec<&str> = text.lines().collect();
    let (head, tail) = lines.split_at(lines.len() - 1);
    text = format!(
        "{}\n{{\"t_ms\":500,\"type\":\"from_the_future\",\"x\":1}}\nnot json\n{}\n",
        head.join("\n"),
        tail.join("\n")
    );
    let machine = ReplayTreadmill::from_reader(text.as_bytes()).unwrap();
    let mut link = setup(&machine);
    machine.advance(ms(1000));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x00, 0x01]));
}

#[test]
fn a_torn_last_line_ends_the_log_at_the_record_before() {
    let mut log = Log::new();
    log.up(0).rx(1000, DATA, "0001").rx(2000, DATA, "0002");
    let text = log.text();
    // Cut in the middle of the last line.
    let torn = &text[..text.len() - 10];
    let machine = ReplayTreadmill::from_reader(torn.as_bytes()).unwrap();
    let mut link = setup(&machine);
    machine.advance(ms(1000));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x00, 0x01]));
    assert!(
        next(&mut link).is_pending(),
        "the end is reached, not passed"
    );
    machine.advance(ms(1));
    assert!(is_down(next(&mut link)), "the log ends at 1000 ms");
}

// --- setup ------------------------------------------------------------------------------------

#[test]
fn setup_is_answered_by_characteristic_and_order() {
    let mut log = Log::new();
    log.link(0, LinkEvent::Up)
        .subscribe(0, DATA, None)
        .subscribe(0, STATUS, Some("att_error_0x0e"))
        .read(0, FEATURE, "01")
        .read(0, FEATURE, "02");
    let id = log.tx(0, TxOp::Read, expand(uuid::SUPPORTED_SPEED_RANGE), None);
    log.result(0, TxOp::Read, id, Some("not_found"), None);
    let machine = log.machine();
    let mut link = machine.connect().unwrap();
    // Asked in another order than recorded: matched by characteristic.
    assert_eq!(ready(poll_once(link.read(FEATURE))).unwrap(), [0x01]);
    assert!(matches!(
        ready(poll_once(link.subscribe(STATUS))),
        Err(TransportError::ErrorResponse { code: 0x0e })
    ));
    assert_eq!(ready(poll_once(link.read(FEATURE))).unwrap(), [0x02]);
    assert!(ready(poll_once(link.subscribe(DATA))).is_ok());
    assert!(matches!(
        ready(poll_once(link.read(expand(uuid::SUPPORTED_SPEED_RANGE)))),
        Err(TransportError::CharacteristicNotFound { .. })
    ));
    assert!(machine.divergences().is_empty());
    // A third read of the feature: the log has none.
    assert!(matches!(
        ready(poll_once(link.read(FEATURE))),
        Err(TransportError::Backend(_))
    ));
    assert_eq!(
        machine.divergences(),
        [Divergence {
            t_ms: 0,
            op: TxOp::Read,
            characteristic: FEATURE,
            expected_hex: None,
            got_hex: None,
        }]
    );
}

#[test]
fn a_recorded_timeout_never_completes() {
    let mut log = Log::new();
    log.up(0);
    let id = log.tx(0, TxOp::Read, STATUS, None);
    log.result(5000, TxOp::Read, id, Some("timeout"), None);
    let machine = log.machine();
    let mut link = setup(&machine);
    assert!(poll_once(link.read(STATUS)).is_pending());
}

// --- timing -----------------------------------------------------------------------------------

#[test]
fn notifications_come_at_their_time_after_link_up() {
    let mut log = Log::new();
    log.up(3000).rx(4000, DATA, "0a").rx(5000, STATUS, "04");
    let machine = log.machine();
    // Connected at another virtual time than recorded: times count from this link-up.
    machine.advance(ms(250));
    let mut link = setup(&machine);
    machine.advance(ms(999));
    assert!(next(&mut link).is_pending(), "one ms early");
    machine.advance(ms(1));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x0a]));
    assert!(next(&mut link).is_pending());
    machine.advance(ms(1000));
    assert_eq!(value(next(&mut link)), (STATUS, vec![0x04]));
}

#[test]
fn records_at_the_same_time_keep_their_order() {
    let mut log = Log::new();
    log.up(0)
        .rx(1000, STATUS, "04")
        .rx(1000, DATA, "01")
        .rx(1000, DATA, "02");
    let machine = log.machine();
    let mut link = setup(&machine);
    machine.advance(ms(1000));
    assert_eq!(value(next(&mut link)), (STATUS, vec![0x04]));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x01]));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x02]));
    assert!(next(&mut link).is_pending());
}

#[test]
fn negative_pre_roll_times_play_like_any_other() {
    let mut log = Log::new();
    log.up(-2000).rx(-1500, DATA, "01");
    let machine = log.machine();
    let mut link = setup(&machine);
    assert_eq!(machine.log_ms(), Some(-2000));
    machine.advance(ms(499));
    assert!(next(&mut link).is_pending());
    machine.advance(ms(1));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x01]));
}

#[test]
fn a_record_before_its_link_up_is_due_at_once() {
    let mut log = Log::new();
    log.up(1000);
    // Out of order in the file: earlier than the link-up above it.
    log.rx(900, DATA, "01").rx(1500, DATA, "02");
    let machine = log.machine();
    let mut link = setup(&machine);
    assert_eq!(value(next(&mut link)), (DATA, vec![0x01]));
    assert!(next(&mut link).is_pending());
}

#[test]
fn only_subscribed_characteristics_are_delivered() {
    let mut log = Log::new();
    log.up(0).rx(100, DATA, "01").rx(200, STATUS, "04");
    log.rx_from(150, HR, "0048", RxSource::Sensor);
    let machine = log.machine();
    let mut link = machine.connect().unwrap();
    ready(poll_once(link.subscribe(STATUS))).unwrap();
    machine.advance(ms(200));
    assert_eq!(value(next(&mut link)), (STATUS, vec![0x04]));
    assert!(next(&mut link).is_pending());
}

#[test]
fn a_dropped_wait_loses_nothing() {
    let mut log = Log::new();
    log.up(0).rx(100, DATA, "01");
    let machine = log.machine();
    let mut link = setup(&machine);
    assert!(next(&mut link).is_pending());
    machine.advance(ms(100));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x01]));
}

// --- writes -----------------------------------------------------------------------------------

#[test]
fn a_matching_write_is_answered_as_recorded() {
    let mut log = Log::new();
    log.up(0)
        .write(1000, "00", None, Some((1000, "800001")))
        .write(2000, "02e803", None, Some((2120, "800201")));
    let machine = log.machine();
    let mut link = setup(&machine);
    machine.advance(ms(1000));
    ready(poll_once(link.write(POINT, &[0x00]))).unwrap();
    assert_eq!(value(next(&mut link)), (POINT, vec![0x80, 0x00, 0x01]));
    machine.advance(ms(1000));
    ready(poll_once(link.write(POINT, &[0x02, 0xe8, 0x03]))).unwrap();
    machine.advance(ms(119));
    assert!(next(&mut link).is_pending(), "the recorded delay is kept");
    machine.advance(ms(1));
    assert_eq!(value(next(&mut link)), (POINT, vec![0x80, 0x02, 0x01]));
    assert!(machine.divergences().is_empty());
}

#[test]
fn a_different_write_is_a_divergence_and_answered_as_recorded() {
    let mut log = Log::new();
    log.up(100)
        .write(1100, "02e803", None, Some((1100, "800201")));
    let machine = log.machine();
    let mut link = setup(&machine);
    machine.advance(ms(1000));
    ready(poll_once(link.write(POINT, &[0x02, 0xd0, 0x07]))).unwrap();
    assert_eq!(value(next(&mut link)), (POINT, vec![0x80, 0x02, 0x01]));
    let divergences = machine.divergences();
    assert_eq!(
        divergences,
        [Divergence {
            t_ms: 1100,
            op: TxOp::Write,
            characteristic: POINT,
            expected_hex: Some("02e803".to_owned()),
            got_hex: Some("02d007".to_owned()),
        }]
    );
    assert_eq!(
        divergences[0].to_string(),
        "t_ms 1100: Write on 0x2ad9: expected 02e803, got 02d007"
    );
}

#[test]
fn writes_are_matched_by_op_code() {
    let mut log = Log::new();
    log.up(0)
        .write(10, "02e803", None, Some((10, "800201")))
        .write(20, "030a00", None, Some((20, "800301")));
    let machine = log.machine();
    let mut link = setup(&machine);
    // Incline first: still answered with the incline's answer.
    ready(poll_once(link.write(POINT, &[0x03, 0x0a, 0x00]))).unwrap();
    assert_eq!(value(next(&mut link)), (POINT, vec![0x80, 0x03, 0x01]));
    ready(poll_once(link.write(POINT, &[0x02, 0xe8, 0x03]))).unwrap();
    assert_eq!(value(next(&mut link)), (POINT, vec![0x80, 0x02, 0x01]));
    assert!(machine.divergences().is_empty());
}

#[test]
fn a_write_the_log_has_no_answer_for_is_accepted_and_never_answered() {
    let mut log = Log::new();
    log.up(0).rx(60_000, DATA, "01");
    let machine = log.machine();
    let mut link = setup(&machine);
    machine.advance(ms(500));
    ready(poll_once(link.write(POINT, &[0x07]))).unwrap();
    machine.advance(ms(10_000));
    assert!(
        next(&mut link).is_pending(),
        "no answer: the command times out"
    );
    assert_eq!(
        machine.divergences(),
        [Divergence {
            t_ms: 500,
            op: TxOp::Write,
            characteristic: POINT,
            expected_hex: None,
            got_hex: Some("07".to_owned()),
        }]
    );
    // An empty write has no op code: nothing recorded for it either.
    ready(poll_once(link.write(POINT, &[]))).unwrap();
    assert_eq!(machine.divergences().len(), 2);
}

#[test]
fn a_recorded_write_without_an_answer_stays_unanswered() {
    let mut log = Log::new();
    log.up(0).write(10, "00", None, None).rx(20_000, DATA, "01");
    let machine = log.machine();
    let mut link = setup(&machine);
    ready(poll_once(link.write(POINT, &[0x00]))).unwrap();
    machine.advance(ms(10_000));
    assert!(next(&mut link).is_pending());
    assert!(machine.divergences().is_empty());
}

#[test]
fn recorded_write_failures_are_played() {
    let mut log = Log::new();
    log.up(0)
        .write(10, "00", Some("att_error_0xfd"), None)
        .write(20, "07", Some("timeout"), None)
        .write(30, "08", Some("disconnected"), None);
    let machine = log.machine();
    let mut link = setup(&machine);
    assert!(matches!(
        ready(poll_once(link.write(POINT, &[0x00]))),
        Err(TransportError::ErrorResponse { code: 0xfd })
    ));
    assert!(poll_once(link.write(POINT, &[0x07])).is_pending());
    assert!(is_down(poll_once(link.write(POINT, &[0x08]))));
    assert!(is_down(next(&mut link)), "disconnected stays disconnected");
}

// --- link events and the end of the log ---------------------------------------------------------

#[test]
fn a_link_drop_and_reconnect_are_reproduced() {
    let mut log = Log::new();
    log.up(0).rx(1000, DATA, "01").link(2000, LinkEvent::Down);
    log.push(
        2100,
        Record::Link(Link {
            error: Some("link dropped".to_owned()),
            ..Link::event(LinkEvent::ConnectFailed)
        }),
    );
    log.up(4000)
        .rx(5000, DATA, "02")
        .link(6000, LinkEvent::Down);
    let machine = log.machine();
    assert_eq!(machine.links_left(), 2);
    let mut link = setup(&machine);
    machine.advance(ms(2000));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x01]));
    assert!(
        next(&mut link).is_pending(),
        "down only after its millisecond"
    );
    machine.advance(ms(1));
    assert!(is_down(next(&mut link)));
    assert!(is_down(poll_once(link.write(POINT, &[0x00]))));

    // Before the recorded link-up: refused with the error the app saw then.
    machine.advance(ms(1000));
    assert_eq!(
        machine.connect().unwrap_err(),
        Refused::NotYet {
            recorded: Some("link dropped".to_owned())
        }
    );
    machine.advance(ms(999));
    assert_eq!(machine.log_ms(), Some(4000));
    let mut link = setup(&machine);
    machine.advance(ms(1000));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x02]));
    machine.advance(ms(1001));
    assert!(is_down(next(&mut link)));
    assert_eq!(machine.connect().unwrap_err(), Refused::NoMoreLinks);
    assert!(machine.divergences().is_empty());
}

#[test]
fn a_refused_connect_without_a_recorded_error_says_so() {
    let mut log = Log::new();
    log.up(0).link(10, LinkEvent::Down).up(5000);
    let machine = log.machine();
    let _first = setup(&machine);
    machine.advance(ms(20));
    let refused = machine.connect().unwrap_err();
    assert_eq!(refused, Refused::NotYet { recorded: None });
    assert_eq!(refused.to_string(), "no link in the log at this time");
}

#[test]
fn the_end_of_the_log_takes_the_link_down() {
    let mut log = Log::new();
    log.up(0).rx(1000, DATA, "01");
    log.push(
        3000,
        Record::Note(Note {
            text: "last".to_owned(),
        }),
    );
    let machine = log.machine();
    let mut link = setup(&machine);
    machine.advance(ms(3000));
    assert_eq!(value(next(&mut link)), (DATA, vec![0x01]));
    assert!(
        next(&mut link).is_pending(),
        "the last record's millisecond still plays"
    );
    machine.advance(ms(1));
    assert!(is_down(next(&mut link)));
    assert!(is_down(poll_once(link.read(FEATURE))));
}

#[test]
fn a_new_connect_replaces_the_open_link() {
    let mut log = Log::new();
    log.up(0).up(0);
    let machine = log.machine();
    let mut first = setup(&machine);
    let _second = setup(&machine);
    assert!(is_down(next(&mut first)));
}

#[test]
fn closing_the_link_ends_it() {
    let mut log = Log::new();
    log.up(0).rx(100, DATA, "01");
    let machine = log.machine();
    let mut link = setup(&machine);
    ready(poll_once(link.disconnect())).unwrap();
    machine.advance(ms(100));
    assert!(is_down(next(&mut link)));
    ready(poll_once(link.disconnect())).unwrap();
}
