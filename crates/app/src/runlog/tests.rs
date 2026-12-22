//! The log tap, its writer thread, the files and the debug zip.

#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::io::{BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fennecpace_ftms::session::{Characteristic, GattFailure};
use fennecpace_scan::runlog::{
    Entry, FILE_PREFIX, Gap, Note, Record, RunLogReader, RunLogWriter, TxOp,
};
use fennecpace_sim::SimConfig;

use super::bundle::{self, CHECK_NAME, INFO_NAME, Job};
use super::writer::{self, Config};
use super::{Msg, Op, Shared, Sink, Tap};
use crate::export::{FileExporter, ReportExporter};
use crate::model::settings::Settings;
use crate::model::tests::{Rig, secs};
use crate::model::view::{LogStatus, RunMode, View};
use crate::model::{App, GattResult, Input, SimOp, UiIntent};

const FLAGS: &str = "simulated-treadmill,run-log";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fennecpace-runlog-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch folder");
    dir
}

fn note(text: &str) -> Record {
    Record::Note(Note {
        text: text.to_owned(),
    })
}

/// A tap on a channel of `capacity` records that the test reads itself.
fn held(capacity: usize) -> (Tap, Receiver<Msg>) {
    let (records, incoming) = sync_channel(capacity);
    let mut sink = Some(Sink {
        records,
        shared: Arc::new(Shared::default()),
        done: None,
    });
    (Tap::new(Box::new(move || sink.take())), incoming)
}

fn drain(incoming: &Receiver<Msg>) -> Vec<Record> {
    incoming
        .try_iter()
        .filter_map(|msg| match msg {
            Msg::Record { record, .. } => Some(record),
            Msg::Flush(_) | Msg::End { .. } => None,
        })
        .collect()
}

fn logs_in(dir: &Path) -> Vec<PathBuf> {
    let mut logs: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|listing| listing.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    logs.sort();
    logs
}

fn read_log(path: &Path) -> Vec<Entry> {
    let file = std::fs::File::open(path).expect("log file");
    RunLogReader::new(BufReader::new(file))
        .map(|entry| entry.expect("a readable record"))
        .collect()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn recording() -> Settings {
    Settings {
        record_logs: true,
        ..Settings::default()
    }
}

/// A short free run on the simulator.
fn free_run(rig: &mut Rig) {
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(800));
    rig.advance(secs(10));
}

// --- the tap ------------------------------------------------------------------------------

#[test]
fn a_disabled_tap_starts_nothing() {
    let started = Arc::new(Mutex::new(0));
    let count = Arc::clone(&started);
    let mut tap = Tap::new(Box::new(move || {
        *count.lock().unwrap() += 1;
        None
    }));
    tap.input(0, &Input::LinkUp);
    tap.op(0, &Op::Read(Characteristic::Feature), true);
    tap.notes(0, false, vec![note("dropped on the floor")]);
    assert_eq!(*started.lock().unwrap(), 0);
    assert_eq!(tap.status(), LogStatus::Off);
    assert!(tap.flush().is_none());
    tap.close(5);
}

#[test]
fn the_log_starts_with_the_first_record_and_time_counts_from_it() {
    let (mut tap, incoming) = held(16);
    tap.notes(5000, true, Vec::new());
    assert_eq!(tap.status(), LogStatus::Recording);
    assert!(incoming.try_recv().is_err(), "nothing happened yet");
    tap.input(7000, &Input::LinkUp);
    tap.input(7250, &Input::LinkDown);
    let messages: Vec<(i64, Record)> = incoming
        .try_iter()
        .map(|msg| match msg {
            Msg::Record { t_ms, record } => (t_ms, record),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(messages.len(), 3);
    let Record::LogStart(start) = &messages[0].1 else {
        panic!("{:?}", messages[0]);
    };
    assert_eq!(messages[0].0, 0);
    assert_eq!(start.app, "fennecpace");
    assert_eq!(start.app_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(start.os, std::env::consts::OS);
    assert_eq!(start.arch, std::env::consts::ARCH);
    assert!(start.heart_rate_included);
    assert!(start.device.is_none());
    assert_eq!(messages[1].0, 0);
    assert_eq!(messages[2].0, 250);
}

#[test]
fn gatt_steps_are_paired_with_their_results() {
    let (mut tap, incoming) = held(64);
    tap.notes(0, true, Vec::new());
    tap.op(0, &Op::Subscribe(Characteristic::TreadmillData), true);
    tap.op(0, &Op::Read(Characteristic::Feature), true);
    tap.op(0, &Op::Read(Characteristic::SpeedRange), false);
    tap.input(
        1,
        &Input::Gatt(GattResult::Read {
            characteristic: Characteristic::SpeedRange,
            result: Err(GattFailure::Att(0x0e)),
        }),
    );
    tap.input(
        2,
        &Input::Gatt(GattResult::Read {
            characteristic: Characteristic::Feature,
            result: Ok(vec![0x0a, 0xff]),
        }),
    );
    tap.input(
        3,
        &Input::Gatt(GattResult::Subscribed {
            characteristic: Characteristic::TreadmillData,
            result: Ok(()),
        }),
    );
    // A result nobody recorded a step for.
    tap.input(
        4,
        &Input::Gatt(GattResult::Subscribed {
            characteristic: Characteristic::Status,
            result: Err(GattFailure::Disconnected),
        }),
    );
    let log = drain(&incoming);
    let ids: Vec<(TxOp, u64, bool)> = log
        .iter()
        .filter_map(|r| match r {
            Record::Tx(tx) => Some((tx.op, tx.id, tx.link)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids,
        [
            (TxOp::Subscribe, 1, true),
            (TxOp::Read, 2, true),
            (TxOp::Read, 3, false)
        ]
    );
    let results: Vec<_> = log
        .iter()
        .filter_map(|r| match r {
            Record::TxResult(result) => Some((
                result.id,
                result.ok,
                result.failure.clone(),
                result.hex.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        [
            (3, false, Some("att_error_0x0e".to_owned()), None),
            (2, true, None, Some("0aff".to_owned())),
            (1, true, None, None),
            (0, false, Some("disconnected".to_owned()), None),
        ]
    );
}

#[test]
fn drops_are_counted_exactly_and_reported_once() {
    // Room for two: the start record and one note.
    let (mut tap, incoming) = held(2);
    tap.notes(0, true, (1..=5).map(|n| note(&format!("n{n}"))).collect());
    assert_eq!(tap.dropped(), 4);
    let first = drain(&incoming);
    assert!(matches!(first.as_slice(), [Record::LogStart(_), Record::Note(n)] if n.text == "n1"));
    tap.notes(1, true, vec![note("n6")]);
    assert_eq!(tap.dropped(), 0);
    let second = drain(&incoming);
    assert_eq!(
        second,
        [Record::Gap(Gap { dropped: 4 }), note("n6")],
        "the gap comes first, with the exact count"
    );
    // Nothing dropped since: no second gap.
    tap.notes(2, true, vec![note("n7")]);
    assert_eq!(drain(&incoming), [note("n7")]);
}

#[test]
fn a_gap_that_fits_alone_counts_the_record_behind_it() {
    let (mut tap, incoming) = held(1);
    // The start record takes the only place: the note is dropped.
    tap.notes(0, true, vec![note("a")]);
    assert_eq!(tap.dropped(), 1);
    drain(&incoming);
    // The gap fits, the note behind it does not: one new drop.
    tap.notes(1, true, vec![note("b")]);
    assert_eq!(drain(&incoming), [Record::Gap(Gap { dropped: 1 })]);
    assert_eq!(tap.dropped(), 1);
}

#[test]
fn a_channel_that_never_takes_anything_only_counts() {
    let (records, incoming) = sync_channel(0);
    let mut sink = Some(Sink {
        records,
        shared: Arc::new(Shared::default()),
        done: None,
    });
    let mut tap = Tap::new(Box::new(move || sink.take()));
    tap.notes(0, true, (0..10).map(|_| note("x")).collect());
    // The start record and ten notes.
    assert_eq!(tap.dropped(), 11);
    assert_eq!(tap.status(), LogStatus::Recording);
    assert!(tap.flush().is_none());
    tap.close(1);
    drop(incoming);
}

#[test]
fn a_dead_writer_makes_the_tap_inert_and_the_status_says_so() {
    let starts = Arc::new(Mutex::new(0));
    let count = Arc::clone(&starts);
    let mut tap = Tap::new(Box::new(move || {
        *count.lock().unwrap() += 1;
        let (records, incoming) = sync_channel(4);
        drop(incoming);
        Some(Sink {
            records,
            shared: Arc::new(Shared::default()),
            done: None,
        })
    }));
    tap.notes(0, true, vec![note("a"), note("b")]);
    assert_eq!(tap.status(), LogStatus::Stopped);
    tap.input(1, &Input::LinkUp);
    tap.op(1, &Op::Read(Characteristic::Feature), true);
    tap.notes(2, true, vec![note("c")]);
    assert_eq!(*starts.lock().unwrap(), 1, "no second writer is started");
    assert_eq!(tap.status(), LogStatus::Stopped);
    // Switching recording off and on again is a new try.
    tap.notes(3, false, Vec::new());
    assert_eq!(tap.status(), LogStatus::Off);
    tap.notes(4, true, vec![note("d")]);
    assert_eq!(*starts.lock().unwrap(), 2);
}

#[test]
fn a_writer_that_cannot_start_shows_as_stopped() {
    let mut tap = Tap::new(Box::new(|| None));
    tap.notes(0, true, vec![note("a")]);
    assert_eq!(tap.status(), LogStatus::Stopped);
    let mut tap = Tap::in_dir(None);
    tap.notes(0, true, vec![note("a")]);
    assert_eq!(tap.status(), LogStatus::Stopped);
}

// --- the writer and its files ---------------------------------------------------------------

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

#[test]
fn an_io_error_stops_the_log_and_the_tap() {
    let mut tap = Tap::new(Box::new(|| {
        let (records, incoming) = sync_channel(1024);
        let shared = Arc::new(Shared::default());
        let theirs = Arc::clone(&shared);
        std::thread::spawn(move || {
            writer::pump(&incoming, RunLogWriter::new(Failing { left: 300 }), &theirs);
        });
        Some(Sink {
            records,
            shared,
            done: None,
        })
    }));
    tap.notes(
        0,
        true,
        (0..20).map(|_| note("twenty bytes of text")).collect(),
    );
    wait_for("the status says stopped", || {
        tap.status() == LogStatus::Stopped
    });
    // The next record finds the writer gone; nothing panics, nothing is returned.
    wait_for("the tap is inert", || {
        tap.notes(1, true, vec![note("more")]);
        tap.flush().is_none()
    });
    assert_eq!(tap.status(), LogStatus::Stopped);
}

#[test]
fn a_directory_that_cannot_be_made_stops_the_log() {
    let dir = scratch("nodir");
    let blocker = dir.join("file");
    std::fs::write(&blocker, "not a directory").unwrap();
    let mut tap = Tap::in_dir(Some(blocker.join("logs")));
    tap.notes(0, true, vec![note("a")]);
    wait_for("stopped", || tap.status() == LogStatus::Stopped);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_is_one_file_that_ends_cleanly() {
    let dir = scratch("session").join("logs");
    let mut rig = Rig::with(recording(), Some(FLAGS), SimConfig::full_control());
    let config = Config {
        capacity: 100_000,
        ..Config::new(dir.clone())
    };
    rig.tap = Tap::new(Box::new(move || writer::spawn(config.clone())));
    free_run(&mut rig);
    assert_eq!(rig.view().troubleshooting.status, LogStatus::Recording);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert_eq!(rig.tap.dropped(), 0);
    rig.tap.close(1_000_000);
    assert_eq!(rig.view().troubleshooting.status, LogStatus::Off);

    let logs = logs_in(&dir);
    assert_eq!(logs.len(), 1, "one file per session: {logs:?}");
    let name = logs[0].file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with(FILE_PREFIX) && name.ends_with(".jsonl"),
        "{name}"
    );
    let entries = read_log(&logs[0]);
    assert!(matches!(entries[0].record, Record::LogStart(_)));
    let Record::LogEnd(end) = &entries.last().unwrap().record else {
        panic!("{:?}", entries.last());
    };
    assert_eq!(end.reason, "app_exit");
    assert_eq!(end.dropped, 0);
    assert_eq!(end.records, u64::try_from(entries.len()).unwrap() - 1);
    let writes = entries
        .iter()
        .filter(|e| matches!(&e.record, Record::Tx(tx) if tx.op == TxOp::Write))
        .count();
    assert_eq!(writes, rig.writes.len());
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn switching_recording_off_ends_the_file_and_on_again_starts_another() {
    let dir = scratch("toggle").join("logs");
    let mut rig = Rig::with(recording(), Some(FLAGS), SimConfig::full_control());
    rig.tap = Tap::in_dir(Some(dir.clone()));
    rig.connect();
    rig.ui(UiIntent::SetRecordLogs(false));
    assert_eq!(rig.view().troubleshooting.status, LogStatus::Off);
    wait_for("the first file is finished", || {
        logs_in(&dir).first().is_some_and(|path| {
            std::fs::read_to_string(path).is_ok_and(|text| text.contains("\"log_end\""))
        })
    });
    let first = read_log(&logs_in(&dir)[0]);
    assert!(
        matches!(&first.last().unwrap().record, Record::LogEnd(end) if end.reason == "disabled")
    );
    rig.advance(secs(2));
    assert_eq!(logs_in(&dir).len(), 1, "nothing is written while off");
    rig.ui(UiIntent::SetRecordLogs(true));
    rig.advance(secs(2));
    rig.tap.close(1_000_000);
    let logs = logs_in(&dir);
    // The same second gives the second file a numbered name.
    assert_eq!(logs.len(), 2, "{logs:?}");
    for log in &logs {
        let entries = read_log(log);
        assert!(matches!(entries[0].record, Record::LogStart(_)));
        // Each file stands alone: it says what the app was set to.
        assert!(
            entries
                .iter()
                .any(|e| matches!(e.record, Record::Context(_))),
            "{log:?}"
        );
    }
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn the_size_bound_mid_run_stops_the_log_not_the_run() {
    let dir = scratch("bound").join("logs");
    let mut rig = Rig::with(recording(), Some(FLAGS), SimConfig::full_control());
    let config = Config {
        bound: 6000,
        reserve: 1000,
        capacity: 100_000,
        ..Config::new(dir.clone())
    };
    rig.tap = Tap::new(Box::new(move || writer::spawn(config.clone())));
    free_run(&mut rig);
    wait_for("the log is full", || {
        rig.view().troubleshooting.status == LogStatus::Full
    });
    // The run goes on as if nothing had happened.
    assert_eq!(rig.view().run.mode, RunMode::Free);
    rig.ui(UiIntent::RequestSpeed(900));
    rig.advance(secs(10));
    assert_eq!(rig.sim_target(), 900);
    assert_eq!(rig.view().troubleshooting.status, LogStatus::Full);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    assert_eq!(rig.view().run.mode, RunMode::None);
    rig.tap.close(1_000_000);

    let logs = logs_in(&dir);
    assert_eq!(logs.len(), 1);
    let size = std::fs::metadata(&logs[0]).unwrap().len();
    assert!(size <= 6000, "{size}");
    let entries = read_log(&logs[0]);
    let n = entries.len();
    assert!(matches!(entries[n - 2].record, Record::Limit(limit) if limit.bytes == 6000));
    assert!(
        matches!(&entries[n - 1].record, Record::LogEnd(end) if end.dropped > 0 && end.reason == "app_exit")
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn only_the_newest_logs_are_kept_and_never_less_than_the_current_one() {
    let dir = scratch("keep").join("logs");
    std::fs::create_dir_all(&dir).unwrap();
    // Twelve logs of the last twelve hours: young enough to be judged by their number alone.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let old: Vec<String> = (1..=12_u64)
        .map(|n| fennecpace_scan::runlog::file_name(now - (13 - n) * 3600))
        .collect();
    for name in &old {
        std::fs::write(dir.join(name), "old\n").unwrap();
    }
    std::fs::write(dir.join("notes.txt"), "not a log").unwrap();
    let mut tap = Tap::in_dir(Some(dir.clone()));
    tap.notes(0, true, vec![note("a")]);
    tap.close(10);
    let names: Vec<String> = logs_in(&dir)
        .iter()
        .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        names.len(),
        writer::KEEP + 1,
        "ten logs and the other file: {names:?}"
    );
    assert!(names.contains(&"notes.txt".to_owned()));
    // The three oldest went: nine old ones stay next to the new one.
    assert!(!names.contains(&old[2]));
    assert!(names.contains(&old[3]));
    assert!(
        names
            .iter()
            .any(|n| !old.contains(n) && n.starts_with(FILE_PREFIX))
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn a_second_log_of_the_same_second_gets_its_own_file() {
    let dir = scratch("second");
    let (_, first) = writer::open(&dir, 86_400).unwrap();
    let (_, second) = writer::open(&dir, 86_400).unwrap();
    assert_eq!(
        first.file_name().unwrap(),
        "fennecpace-log-19700102-000000.jsonl"
    );
    assert_eq!(
        second.file_name().unwrap(),
        "fennecpace-log-19700102-000000-2.jsonl"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_flush_request_puts_the_records_on_disk() {
    let dir = scratch("flush").join("logs");
    let mut tap = Tap::in_dir(Some(dir.clone()));
    tap.notes(0, true, vec![note("on disk after the flush")]);
    let flushed = tap.flush().expect("a writer is running");
    flushed
        .recv_timeout(Duration::from_secs(10))
        .expect("the writer answered");
    let logs = logs_in(&dir);
    let text = std::fs::read_to_string(&logs[0]).unwrap();
    assert!(text.contains("on disk after the flush"), "{text}");
    tap.close(1);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn a_link_loss_is_on_disk_at_once() {
    let dir = scratch("urgent").join("logs");
    let mut tap = Tap::in_dir(Some(dir.clone()));
    tap.notes(0, true, Vec::new());
    tap.input(0, &Input::LinkUp);
    tap.input(10, &Input::LinkDown);
    // Well inside the one-second flush: the record that says the link went is written out.
    wait_for("the link loss is on disk", || {
        logs_in(&dir).first().is_some_and(|path| {
            std::fs::read_to_string(path).is_ok_and(|text| text.contains("\"event\":\"down\""))
        })
    });
    tap.close(20);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// --- the debug zip --------------------------------------------------------------------------

fn unzip(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("a zip");
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).expect("entry");
            let mut contents = Vec::new();
            file.read_to_end(&mut contents).expect("readable");
            (file.name().expect("a name").into_owned(), contents)
        })
        .collect()
}

fn names(entries: &[(String, Vec<u8>)]) -> Vec<&str> {
    entries.iter().map(|(name, _)| name.as_str()).collect()
}

fn three_logs(name: &str) -> PathBuf {
    let dir = scratch(name);
    for (day, size) in [(1, 1000), (2, 2000), (3, 3000)] {
        std::fs::write(
            dir.join(format!("fennecpace-log-2026010{day}-120000.jsonl")),
            vec![b'a' + day; size],
        )
        .unwrap();
    }
    std::fs::write(dir.join("settings.json"), "{}").unwrap();
    dir
}

#[test]
fn the_zip_opens_and_holds_info_report_and_logs_newest_first() {
    let dir = three_logs("zip");
    let bytes = bundle::build(
        Some(&dir),
        "{\"a\":1}\n",
        Some("{\"report\":true}\n"),
        1 << 20,
    )
    .expect("built");
    let entries = unzip(&bytes);
    assert_eq!(
        names(&entries),
        [
            INFO_NAME,
            CHECK_NAME,
            "logs/fennecpace-log-20260103-120000.jsonl",
            "logs/fennecpace-log-20260102-120000.jsonl",
            "logs/fennecpace-log-20260101-120000.jsonl",
        ]
    );
    assert_eq!(entries[0].1, b"{\"a\":1}\n");
    assert_eq!(entries[1].1, b"{\"report\":true}\n");
    assert_eq!(entries[2].1, vec![b'd'; 3000]);
    assert_eq!(entries[4].1, vec![b'b'; 1000]);
    assert!(bytes.len() < 3000, "deflated: {}", bytes.len());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_zip_respects_the_size_cap_on_logs() {
    let dir = three_logs("cap");
    let picked = |budget| -> Vec<u64> {
        bundle::pick_logs(&dir, budget)
            .iter()
            .map(|(_, _, size)| *size)
            .collect()
    };
    assert_eq!(picked(6000), [3000, 2000, 1000], "exactly at the cap: all");
    assert_eq!(picked(5999), [3000, 2000], "one byte short: not the oldest");
    assert_eq!(picked(3000), [3000]);
    assert_eq!(
        picked(2999),
        Vec::<u64>::new(),
        "the newest alone is too big"
    );
    assert_eq!(picked(0), Vec::<u64>::new());
    assert_eq!(picked(u64::MAX), [3000, 2000, 1000]);
    let bytes = bundle::build(Some(&dir), "{}", None, 5999).unwrap();
    let entries = unzip(&bytes);
    assert_eq!(
        names(&entries),
        [
            INFO_NAME,
            "logs/fennecpace-log-20260103-120000.jsonl",
            "logs/fennecpace-log-20260102-120000.jsonl",
        ]
    );
    let total: usize = entries[1..].iter().map(|(_, c)| c.len()).sum();
    assert!(total <= 5999);
    assert_eq!(bundle::MAX_LOG_BYTES, 32 * 1024 * 1024);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_zip_without_logs_holds_the_app_facts_alone() {
    let empty = scratch("empty");
    for logs in [None, Some(empty.join("missing")), Some(empty.clone())] {
        let bytes = bundle::build(logs.as_deref(), "{}", None, 1 << 20).unwrap();
        assert_eq!(names(&unzip(&bytes)), [INFO_NAME]);
    }
    let _ = std::fs::remove_dir_all(empty);
}

/// Keeps what is exported, or refuses.
#[derive(Debug, Default)]
struct Kept {
    files: Mutex<Vec<(String, Vec<u8>, String)>>,
    refuse: Mutex<Option<String>>,
}

impl ReportExporter for Kept {
    fn export(&self, _file_name: &str, _contents: &str) -> Result<String, String> {
        Err("the debug export is not text".to_owned())
    }

    fn export_bytes(
        &self,
        _: crate::export::FileKind,
        file_name: &str,
        contents: &[u8],
        mime: &str,
    ) -> Result<String, String> {
        if let Some(reason) = self.refuse.lock().unwrap().clone() {
            return Err(reason);
        }
        self.files
            .lock()
            .unwrap()
            .push((file_name.to_owned(), contents.to_vec(), mime.to_owned()));
        Ok(format!("Kept {file_name}"))
    }
}

#[test]
fn the_export_hands_the_zip_to_the_exporter_and_passes_a_failure_on() {
    let dir = three_logs("export");
    let job = |flushed| Job {
        logs: Some(dir.clone()),
        file_name: "fennecpace-debug-20260101-000000.zip".to_owned(),
        info: "{}".to_owned(),
        check_report: None,
        flushed,
    };
    let kept = Kept::default();
    // A writer that never answers the flush is not waited for beyond its bound; one that is
    // gone is not waited for at all.
    let (ack, flushed) = std::sync::mpsc::channel::<()>();
    drop(ack);
    assert_eq!(
        bundle::export(job(Some(flushed)), &kept),
        Ok("Kept fennecpace-debug-20260101-000000.zip".to_owned())
    );
    {
        let files = kept.files.lock().unwrap();
        assert_eq!(files[0].2, "application/zip");
        // The app facts, the Bluetooth trace and the three logs.
        assert_eq!(unzip(&files[0].1).len(), 5);
    }
    *kept.refuse.lock().unwrap() = Some("no room".to_owned());
    assert_eq!(bundle::export(job(None), &kept), Err("no room".to_owned()));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn further_texts_sit_between_the_report_and_the_logs() {
    let dir = three_logs("texts");
    let texts = [
        ("bluetooth-trace.txt".to_owned(), "one\ntwo\n".to_owned()),
        ("system-log.txt".to_owned(), String::new()),
    ];
    let bytes = bundle::build_with(Some(&dir), "{}", Some("{}"), 1 << 20, &texts).expect("built");
    let entries = unzip(&bytes);
    assert_eq!(
        names(&entries)[..4],
        [
            INFO_NAME,
            bundle::CHECK_NAME,
            "bluetooth-trace.txt",
            "system-log.txt"
        ]
    );
    assert_eq!(entries[2].1, b"one\ntwo\n");
    // An empty text is still an entry: its absence would read as "not gathered".
    assert!(entries[3].1.is_empty());
    assert!(names(&entries)[4].starts_with("logs/"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_texts_gathered_at_export_always_hold_the_bluetooth_trace() {
    // Its lines are not looked at here: the trace is one for the whole process, and other
    // tests of this program switch it with their session log.
    let texts = bundle::texts();
    let trace = texts
        .iter()
        .find(|(name, _)| name == bundle::TRACE_NAME)
        .map(|(_, text)| text.as_str())
        .expect("the trace is always there");
    assert!(trace.starts_with("bluetooth trace;"));
}

#[test]
fn the_desktop_exporter_writes_the_zip_as_a_file() {
    let dir = scratch("desktop");
    let exporter = FileExporter::new(vec![dir.clone()]);
    let bytes = bundle::build(None, "{}", None, 0).unwrap();
    let said = exporter
        .export_bytes(
            crate::export::FileKind::DebugInfo,
            "fennecpace-debug-20260101-000000.zip",
            &bytes,
            bundle::MIME,
        )
        .expect("written");
    let path = dir.join("fennecpace-debug-20260101-000000.zip");
    assert_eq!(said, format!("Saved as {}", path.display()));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(names(&unzip(&std::fs::read(path).unwrap())), [INFO_NAME]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_exporter_for_text_only_refuses_a_zip_in_plain_words() {
    #[derive(Debug)]
    struct TextOnly;
    impl ReportExporter for TextOnly {
        fn export(&self, file_name: &str, contents: &str) -> Result<String, String> {
            Ok(format!("{file_name}: {}", contents.len()))
        }
    }
    assert_eq!(
        TextOnly.export_bytes(
            crate::export::FileKind::DebugInfo,
            "a.json",
            b"{}",
            "application/json"
        ),
        Ok("a.json: 2".to_owned())
    );
    let zip = bundle::build(None, "{}", None, 0).unwrap();
    assert_eq!(
        TextOnly.export_bytes(
            crate::export::FileKind::DebugInfo,
            "a.zip",
            &zip,
            bundle::MIME
        ),
        Err("this build cannot export this kind of file".to_owned())
    );
}

// --- the real driver ------------------------------------------------------------------------

/// The driver thread with its tap, the writer thread and the export thread, on the simulator
/// in real time: a session is recorded, shown as recording, exported while it runs, and the
/// file ends cleanly when the app quits.
#[test]
fn the_driver_records_a_session_and_exports_it_while_it_runs() {
    use crate::driver::{self, Message};
    use crate::persist::Store;

    let dir = scratch("driver");
    let logs = dir.join("logs");
    let app = App::new(crate::model::tests::agreed(recording()), Some(FLAGS));
    let (messages, rx) = tokio::sync::mpsc::unbounded_channel();
    let latest: Arc<Mutex<Option<View>>> = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&latest);
    let push = move |view: View| *seen.lock().unwrap() = Some(view);
    let kept = Arc::new(Kept::default());
    let exporter = Arc::clone(&kept) as Arc<dyn ReportExporter>;
    let logs_dir = logs.clone();
    let thread = std::thread::spawn(move || {
        driver::run(
            app,
            Store::new(None),
            rx,
            push,
            driver::Audio {
                player: Box::new(crate::sound::Silent),
                voice: crate::speech::Voice::new(Arc::new(crate::speech::NoSpeech)),
                pod: crate::foot_pod::Pod::new(Arc::new(crate::foot_pod::NoFootPod)),
            },
            exporter,
            driver::Folders {
                logs: Some(logs_dir),
                import: None,
                updates: None,
                voices: None,
                zone: None,
                scanner: None,
            },
        )
        .expect("the driver ran");
    });
    let view = || latest.lock().unwrap().clone();
    let ui = |intent| {
        messages
            .send(Message::Ui(intent))
            .expect("the driver listens")
    };

    ui(UiIntent::ConnectSimulator);
    wait_for("in control", || {
        view().is_some_and(|v| v.connection.link == crate::model::view::LinkState::InControl)
    });
    ui(UiIntent::StartFreeRun);
    ui(UiIntent::Sim(SimOp::StartBelt));
    ui(UiIntent::RequestSpeed(500));
    wait_for("the run is recorded", || {
        view().is_some_and(|v| {
            v.run.mode == RunMode::Free
                && v.troubleshooting.status == LogStatus::Recording
                && v.run.targets.speed_accepted
        })
    });
    ui(UiIntent::ExportDebug);
    wait_for("the export answered", || {
        view().is_some_and(|v| !v.troubleshooting.export_message.is_empty())
    });
    let shown = view().unwrap().troubleshooting;
    assert!(shown.export_ok, "{}", shown.export_message);
    ui(UiIntent::Stop);
    wait_for("the run ended", || {
        view().is_some_and(|v| v.run.mode == RunMode::None)
    });
    messages.send(Message::Quit).unwrap();
    thread.join().expect("the driver thread");

    // The zip: the app facts and the log of this very session, flushed first.
    let files = kept.files.lock().unwrap();
    assert_eq!(files.len(), 1);
    assert!(files[0].0.starts_with("fennecpace-debug-") && files[0].0.ends_with(".zip"));
    let entries = unzip(&files[0].1);
    assert_eq!(entries[0].0, INFO_NAME);
    assert_eq!(entries[1].0, bundle::TRACE_NAME);
    assert_eq!(entries.len(), 3, "{:?}", names(&entries));
    assert!(entries[2].0.starts_with("logs/fennecpace-log-"));
    let exported: Vec<Entry> = RunLogReader::new(Cursor::new(entries[2].1.clone()))
        .map(|e| e.expect("readable"))
        .collect();
    assert!(matches!(exported[0].record, Record::LogStart(_)));
    assert!(
        exported
            .iter()
            .any(|e| matches!(&e.record, Record::Tx(tx) if tx.op == TxOp::Write)),
        "the writes up to the export are in it"
    );

    // The file on disk: complete, ended by the quit.
    let on_disk = logs_in(&logs);
    assert_eq!(on_disk.len(), 1);
    let entries = read_log(&on_disk[0]);
    assert!(
        matches!(&entries.last().unwrap().record, Record::LogEnd(end) if end.reason == "app_exit" && end.dropped == 0)
    );
    assert!(entries.len() > exported.len());
    assert!(
        entries
            .iter()
            .any(|e| matches!(&e.record, Record::Stop(stop) if stop.cause == "user"))
    );
    let _ = std::fs::remove_dir_all(dir);
}
