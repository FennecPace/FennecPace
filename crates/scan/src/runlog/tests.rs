#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a failed expectation is a failed test"
)]

use std::io::{self, Write};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

use super::record::*;
use super::writer::line;
use super::*;

fn link(event: LinkEvent) -> Link {
    Link::event(event)
}

/// One record of every type, in [`Record::TYPES`] order.
fn every_record() -> Vec<Record> {
    let mut start = LogStart::new(1_765_400_000_000, "fennecpace", "0.1.0");
    start.device = Some(DeviceInfo {
        kind: DeviceKind::Treadmill,
        name: Some("Test treadmill".to_owned()),
        simulated: true,
    });
    start.heart_rate_included = true;
    vec![
        Record::LogStart(start),
        Record::Context(Context {
            settings: Some(ControlSettings {
                max_speed_raw: 1200,
                max_incline_raw: 100,
                ramp_raw_per_s: 100,
                gentle_stop_raw: 400,
                units: "metric".to_owned(),
            }),
            flags: vec!["run-log".to_owned()],
            machine: Some(MachineInfo {
                features_hex: Some("0c14000003000000".to_owned()),
                speed_range: Some(RangeRaw {
                    minimum_raw: 100,
                    maximum_raw: 2000,
                    increment_raw: 10,
                }),
                incline_range: Some(RangeRaw {
                    minimum_raw: -30,
                    maximum_raw: 150,
                    increment_raw: 5,
                }),
                mode: Some("full_control".to_owned()),
                control: Some("granted".to_owned()),
            }),
            run: Some(RunSetup {
                kind: RunKind::Workout,
                workout: Some(WorkoutInfo {
                    name: "Intervals".to_owned(),
                    steps: vec![WorkoutStep {
                        duration_s: 60,
                        speed_raw: 800,
                        incline_raw: -10,
                    }],
                }),
            }),
        }),
        Record::Rx(Rx {
            char: "0x2acd".to_owned(),
            hex: "00002c01".to_owned(),
            decoded: Some(json!({ "instantaneous_speed": { "raw": 300 } })),
            decode_error: None,
            source: RxSource::Treadmill,
        }),
        Record::Tx(Tx {
            op: TxOp::Write,
            id: 7,
            char: "0x2ad9".to_owned(),
            hex: Some("02e803".to_owned()),
            decoded: Some(json!({ "request": "set_target_speed" })),
            decode_error: None,
            link: true,
        }),
        Record::TxResult(TxResult {
            op: TxOp::Read,
            id: 8,
            ok: false,
            failure: Some("not connected".to_owned()),
            hex: None,
        }),
        Record::Intent(Intent {
            source: IntentSource::User,
            intent: "set_speed".to_owned(),
            value_raw: Some(1500),
        }),
        Record::Resolved(Resolved {
            axis: Axis::Speed,
            requested_raw: 1500,
            target_raw: 1200,
            adjustment: "user_cap".to_owned(),
        }),
        Record::Refused(Refused {
            reason: "link down".to_owned(),
            intent: Some("start".to_owned()),
            value_raw: None,
        }),
        Record::Target(Target {
            axis: Axis::Incline,
            target_raw: -5,
            goal_raw: Some(-20),
        }),
        Record::RampStep(RampStep {
            written_raw: 650,
            goal_raw: Some(1000),
            stopping: false,
        }),
        Record::CommandFailed(CommandFailed {
            request: "set_target_speed".to_owned(),
            failure: "timeout".to_owned(),
            id: Some(7),
        }),
        Record::Link(Link {
            error: Some("connect failed: redacted".to_owned()),
            ..link(LinkEvent::ConnectFailed)
        }),
        Record::Gate(Gate {
            state: "reduction_only".to_owned(),
            detail: None,
        }),
        Record::GateAnswer(GateAnswer {
            answer: "permitted".to_owned(),
            path: "reduction".to_owned(),
            request: Some("set_target_speed".to_owned()),
            value_raw: Some(700),
            detail: None,
        }),
        Record::Stop(Stop {
            cause: "user".to_owned(),
            kind: "in_progress".to_owned(),
            expires_in_ms: None,
            waited_ms: Some(4200),
            left_ms: Some(55_800),
        }),
        Record::Step(Step {
            index: 0,
            of: Some(5),
            speed_raw: Some(800),
            incline_raw: Some(0),
            duration_s: Some(60),
        }),
        Record::Run(Run {
            event: RunEvent::End,
            kind: RunKind::Free,
            reason: Some("stopped".to_owned()),
        }),
        Record::Sample(Sample {
            speed_raw: Some(u16::MAX),
            incline_raw: Some(i16::MIN),
            hr: Some(142),
            hr_source: Some(HrSource::Sensor),
            phase: "running".to_owned(),
            timers_running: true,
        }),
        Record::Note(Note {
            text: "line one\n\"quoted\" ✓".to_owned(),
        }),
        Record::Gap(Gap { dropped: u64::MAX }),
        Record::Limit(Limit {
            bytes: DEFAULT_BOUND,
        }),
        Record::LogEnd(LogEnd {
            reason: "closed".to_owned(),
            records: 3,
            dropped: 0,
            bytes: 100,
        }),
    ]
}

fn read_all(text: &str) -> (Vec<Entry>, Vec<ReadError>, RunLogReader<&[u8]>) {
    let mut reader = RunLogReader::new(text.as_bytes());
    let mut entries = Vec::new();
    let mut errors = Vec::new();
    for item in reader.by_ref() {
        match item {
            Ok(entry) => entries.push(entry),
            Err(e) => errors.push(e),
        }
    }
    (entries, errors, reader)
}

#[test]
fn every_type_is_listed_once_in_order() {
    let kinds: Vec<&str> = every_record().iter().map(Record::kind).collect();
    assert_eq!(kinds, Record::TYPES);
}

#[test]
fn every_record_type_round_trips() {
    let records = every_record();
    let mut text = String::new();
    for (i, record) in records.iter().enumerate() {
        text.push_str(&line(i64::try_from(i).unwrap() * 10, record).unwrap());
        text.push('\n');
    }
    let (entries, errors, reader) = read_all(&text);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(reader.skipped(), 0);
    assert!(!reader.truncated());
    let back: Vec<Record> = entries.iter().map(|e| e.record.clone()).collect();
    assert_eq!(back, records);
    assert_eq!(entries[3].t_ms, 30);
}

#[test]
fn lines_carry_the_envelope_with_sorted_keys() {
    for record in every_record() {
        let text = line(-5, &record).unwrap();
        assert!(!text.contains('\n'), "{text}");
        let Value::Object(map) = serde_json::from_str::<Value>(&text).unwrap() else {
            unreachable!("an object");
        };
        assert_eq!(map["t_ms"], -5);
        assert_eq!(map["type"], record.kind());
        // Re-serialising in sorted order gives the same text.
        let keys: Vec<&String> = map.keys().collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        let positions: Vec<usize> = keys
            .iter()
            .map(|k| text.find(&format!("\"{k}\":")).unwrap())
            .collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{text}");
    }
}

#[test]
fn empty_options_are_left_out() {
    let text = line(0, &Record::Link(link(LinkEvent::ScanStarted))).unwrap();
    assert_eq!(text, r#"{"event":"scan_started","t_ms":0,"type":"link"}"#);
}

#[test]
fn envelope_matches_the_dev_tool_line() {
    assert_eq!(
        envelope(
            3,
            "mark",
            json!({ "text": "x", "t_ms": 99, "type": "other" })
        ),
        r#"{"t_ms":3,"text":"x","type":"mark"}"#
    );
    assert_eq!(
        envelope(0, "tick", Value::Null),
        r#"{"t_ms":0,"type":"tick"}"#
    );
    assert_eq!(
        envelope(i64::MIN, "n", json!(5)),
        format!(r#"{{"t_ms":{},"type":"n","value":5}}"#, i64::MIN)
    );
}

#[test]
fn writer_writes_every_type_and_finishes_with_its_counts() {
    let mut w = RunLogWriter::new(Vec::new());
    let mut written = Vec::new();
    for record in every_record() {
        let outcome = w.write(1, &record);
        if matches!(record, Record::Limit(_) | Record::LogEnd(_)) {
            assert_eq!(outcome, WriteOutcome::Dropped);
        } else {
            assert_eq!(outcome, WriteOutcome::Written);
            written.push(record);
        }
    }
    let bytes = w.bytes();
    assert!(w.finish(2, "closed"));
    assert!(!w.finish(3, "again"), "a second finish writes nothing");
    assert_eq!(w.write(4, &written[0]), WriteOutcome::Dropped);
    let text = String::from_utf8(w.into_inner()).unwrap();
    let (entries, errors, _) = read_all(&text);
    assert!(errors.is_empty(), "{errors:?}");
    let (last, rest) = entries.split_last().unwrap();
    assert_eq!(
        rest.iter().map(|e| e.record.clone()).collect::<Vec<_>>(),
        written
    );
    assert_eq!(
        last.record,
        Record::LogEnd(LogEnd {
            reason: "closed".to_owned(),
            records: u64::try_from(written.len()).unwrap(),
            dropped: 2,
            bytes,
        })
    );
    assert!(u64::try_from(text.len()).unwrap() > bytes);
}

/// The length of a note record's line with its newline.
fn note_len(text: &str) -> u64 {
    let note = Record::Note(Note {
        text: text.to_owned(),
    });
    u64::try_from(line(0, &note).unwrap().len()).unwrap() + 1
}

/// Writes one note into a writer whose budget (bound minus reserve) is `budget` bytes.
fn bound_case(budget: u64) -> (String, RunLogWriter<Vec<u8>>, WriteOutcome) {
    let reserve = 200;
    let mut w = RunLogWriter::with_bound(Vec::new(), budget + reserve, reserve);
    let outcome = w.write(0, &Record::Note(Note { text: "x".into() }));
    w.finish(1, "closed");
    let text = String::from_utf8(w.get_ref().clone()).unwrap();
    (text, w, outcome)
}

#[test]
fn bound_one_byte_below_the_limit_writes() {
    let (text, w, outcome) = bound_case(note_len("x") + 1);
    assert_eq!(outcome, WriteOutcome::Written);
    assert!(!w.limited());
    assert_eq!(text.lines().count(), 2);
}

#[test]
fn bound_exactly_at_the_limit_writes() {
    let (text, w, outcome) = bound_case(note_len("x"));
    assert_eq!(outcome, WriteOutcome::Written);
    assert!(!w.limited());
    assert!(u64::try_from(text.len()).unwrap() <= w.bound());
}

#[test]
fn bound_one_byte_past_writes_limit_then_log_end() {
    let (text, w, outcome) = bound_case(note_len("x") - 1);
    assert_eq!(outcome, WriteOutcome::Dropped);
    assert!(w.limited());
    assert!(u64::try_from(text.len()).unwrap() <= w.bound());
    let (entries, errors, _) = read_all(&text);
    assert!(errors.is_empty());
    let kinds: Vec<&str> = entries.iter().map(|e| e.record.kind()).collect();
    assert_eq!(kinds, ["limit", "log_end"]);
    assert_eq!(
        entries[1].record,
        Record::LogEnd(LogEnd {
            reason: "closed".to_owned(),
            records: 1,
            dropped: 1,
            bytes: note_limit_len(w.bound()),
        })
    );
}

fn note_limit_len(bound: u64) -> u64 {
    u64::try_from(
        line(0, &Record::Limit(Limit { bytes: bound }))
            .unwrap()
            .len(),
    )
    .unwrap()
        + 1
}

#[test]
fn after_the_limit_everything_is_dropped_and_the_file_stays_bound() {
    let mut w = RunLogWriter::with_bound(Vec::new(), 1000, 300);
    let mut outcomes = Vec::new();
    for i in 0..100 {
        outcomes.push(w.write(i, &Record::Gap(Gap { dropped: 1 })));
    }
    w.finish(100, "closed");
    let written = outcomes
        .iter()
        .filter(|o| **o == WriteOutcome::Written)
        .count();
    assert!(written > 0 && written < 100);
    assert!(
        outcomes[written..]
            .iter()
            .all(|o| *o == WriteOutcome::Dropped)
    );
    assert_eq!(w.dropped(), u64::try_from(100 - written).unwrap());
    let len = u64::try_from(w.get_ref().len()).unwrap();
    assert!(len <= 1000, "{len}");
    assert_eq!(len, w.bytes());
}

#[test]
fn a_bound_too_small_for_anything_writes_nothing() {
    let mut w = RunLogWriter::with_bound(Vec::new(), 0, 10);
    assert_eq!(
        w.write(0, &Record::Gap(Gap { dropped: 0 })),
        WriteOutcome::Dropped
    );
    assert!(!w.finish(0, "closed"));
    assert!(w.get_ref().is_empty());
    assert!(!w.failed());
}

/// Accepts `room` bytes, then fails every write and flush.
struct Failing {
    room: usize,
    taken: Vec<u8>,
    flush_fails: bool,
}

impl Write for Failing {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.room == 0 {
            return Err(io::Error::other("disk full"));
        }
        let n = buf.len().min(self.room);
        self.room -= n;
        self.taken.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.flush_fails {
            Err(io::Error::other("flush failed"))
        } else {
            Ok(())
        }
    }
}

#[test]
fn a_failing_writer_goes_inert_without_panicking() {
    let out = Failing {
        room: 10,
        taken: Vec::new(),
        flush_fails: false,
    };
    let mut w = RunLogWriter::new(out);
    let note = Record::Note(Note {
        text: "longer than ten bytes".to_owned(),
    });
    assert_eq!(w.write(0, &note), WriteOutcome::Inert);
    assert!(w.failed());
    assert_eq!(w.write(1, &note), WriteOutcome::Inert);
    w.flush();
    assert!(!w.finish(2, "closed"));
    assert_eq!(w.records(), 0);
    assert_eq!(w.bytes(), 0);
    assert_eq!(w.dropped(), 0, "inert drops are not counted");
}

#[test]
fn a_failing_flush_makes_the_writer_inert() {
    let out = Failing {
        room: usize::MAX,
        taken: Vec::new(),
        flush_fails: true,
    };
    let mut w = RunLogWriter::new(out);
    assert_eq!(
        w.write(0, &Record::Gap(Gap { dropped: 0 })),
        WriteOutcome::Written
    );
    w.flush();
    assert!(w.failed());
    assert_eq!(
        w.write(1, &Record::Gap(Gap { dropped: 0 })),
        WriteOutcome::Inert
    );
}

#[test]
fn the_dropped_counter_saturates() {
    let mut w = RunLogWriter::new(Vec::new());
    w.set_dropped(u64::MAX - 1);
    let end = Record::LogEnd(LogEnd {
        reason: String::new(),
        records: 0,
        dropped: 0,
        bytes: 0,
    });
    assert_eq!(w.write(0, &end), WriteOutcome::Dropped);
    assert_eq!(w.dropped(), u64::MAX);
    assert_eq!(w.write(0, &end), WriteOutcome::Dropped);
    assert_eq!(w.dropped(), u64::MAX);
}

#[test]
fn a_truncated_last_line_ends_reading_quietly() {
    let full = line(0, &Record::Gap(Gap { dropped: 2 })).unwrap();
    let text = format!("{full}\n{}", &full[..full.len() / 2]);
    let (entries, errors, reader) = read_all(&text);
    assert_eq!(entries.len(), 1);
    assert!(errors.is_empty());
    assert!(reader.truncated());
    // Cut right after the closing brace: still a whole record.
    let (entries, _, reader) = read_all(&full);
    assert_eq!(entries.len(), 1);
    assert!(!reader.truncated());
}

#[test]
fn empty_input_reads_nothing() {
    for text in ["", "\n", "\n  \n"] {
        let (entries, errors, reader) = read_all(text);
        assert!(entries.is_empty() && errors.is_empty());
        assert!(!reader.truncated());
    }
}

#[test]
fn a_bad_line_in_the_middle_is_reported_and_reading_goes_on() {
    let gap = line(0, &Record::Gap(Gap { dropped: 1 })).unwrap();
    let text = format!(
        "{gap}\nnot json\n[1]\n{{\"type\":\"gap\"}}\n{{\"t_ms\":1}}\n{{\"t_ms\":1,\"type\":\"gap\"}}\n{gap}\n"
    );
    let (entries, errors, _) = read_all(&text);
    assert_eq!(entries.len(), 2);
    assert_eq!(errors.len(), 5);
    assert!(matches!(errors[0], ReadError::Json { line: 2, .. }));
    assert!(matches!(errors[1], ReadError::Json { line: 3, .. }));
    assert!(matches!(errors[2], ReadError::Envelope { line: 4, .. }));
    assert!(matches!(errors[3], ReadError::Envelope { line: 5, .. }));
    assert!(matches!(errors[4], ReadError::Record { line: 6, .. }));
}

#[test]
fn unknown_types_and_fields_are_skipped() {
    let text = concat!(
        r#"{"t_ms":0,"type":"from_the_future","x":1}"#,
        "\n",
        r#"{"dropped":4,"later_field":{"a":[1]},"t_ms":5,"type":"gap"}"#,
        "\n",
        r#"{"event":"teleported","t_ms":6,"type":"link"}"#,
        "\n",
    );
    let (entries, errors, reader) = read_all(text);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(reader.skipped(), 1);
    assert_eq!(entries[0].record, Record::Gap(Gap { dropped: 4 }));
    assert_eq!(entries[0].t_ms, 5);
    assert_eq!(entries[1].record, Record::Link(link(LinkEvent::Unknown)));
}

#[test]
fn the_latch_timer_fields_stay_readable_both_ways() {
    // A `stop` written before the timer fields reads with none of them.
    let (entries, errors, _) = read_all(concat!(
        r#"{"cause":"user","kind":"latched","t_ms":7,"type":"stop"}"#,
        "\n"
    ));
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        entries[0].record,
        Record::Stop(Stop {
            cause: "user".to_owned(),
            kind: "latched".to_owned(),
            ..Stop::default()
        })
    );
    // A reader of the older `stop` (cause and kind only) reads the new one: unknown fields
    // are ignored, as for every record.
    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct OlderStop {
        cause: String,
        kind: String,
    }
    let text = line(
        0,
        &Record::Stop(Stop {
            cause: "user".to_owned(),
            kind: "latched".to_owned(),
            expires_in_ms: Some(60_000),
            ..Stop::default()
        }),
    )
    .unwrap();
    assert!(text.contains(r#""expires_in_ms":60000"#), "{text}");
    let older: OlderStop = serde_json::from_str(&text).unwrap();
    assert_eq!(older.kind, "latched");
}

#[test]
fn a_reader_that_does_not_know_the_new_types_skips_them() {
    // `ramp_step` and `gate_answer` as an older reader sees them: types it does not know. The
    // same rule as for any later type: skipped and counted, the rest reads on.
    let step = line(
        1,
        &Record::RampStep(RampStep {
            written_raw: 650,
            goal_raw: Some(1000),
            stopping: false,
        }),
    )
    .unwrap()
    .replace("ramp_step", "from_the_future");
    let answer = line(
        2,
        &Record::GateAnswer(GateAnswer {
            answer: "refused".to_owned(),
            path: "awaiting_confirmation".to_owned(),
            request: None,
            value_raw: None,
            detail: None,
        }),
    )
    .unwrap()
    .replace("gate_answer", "from_the_future_too");
    let text = format!(
        "{step}\n{answer}\n{}\n",
        r#"{"dropped":1,"t_ms":3,"type":"gap"}"#
    );
    let (entries, errors, reader) = read_all(&text);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(reader.skipped(), 2);
    assert_eq!(entries.len(), 1);
}

fn start_line(version: u64, format: &str) -> String {
    let mut v = serde_json::to_value(LogStart::new(0, "fennecpace", "0.1.0")).unwrap();
    v["version"] = json!(version);
    v["format"] = json!(format);
    envelope(0, "log_start", v)
}

#[test]
fn the_current_version_is_read() {
    let text = format!("{}\n", start_line(u64::from(VERSION), FORMAT));
    let (entries, errors, _) = read_all(&text);
    assert!(errors.is_empty());
    assert_eq!(entries.len(), 1);
}

#[test]
fn a_newer_version_is_refused_and_reading_stops() {
    let gap = line(1, &Record::Gap(Gap { dropped: 0 })).unwrap();
    let text = format!("{}\n{gap}\n", start_line(u64::from(VERSION) + 1, FORMAT));
    let (entries, errors, _) = read_all(&text);
    assert!(entries.is_empty());
    assert_eq!(errors.len(), 1);
    assert!(matches!(
        errors[0],
        ReadError::NewerVersion {
            line: 1,
            found: 2,
            known: VERSION
        }
    ));
    assert!(errors[0].to_string().contains("newer"), "{}", errors[0]);
}

#[test]
fn another_format_is_refused() {
    let text = format!("{}\n", start_line(1, "something-else"));
    let (entries, errors, _) = read_all(&text);
    assert!(entries.is_empty());
    assert!(matches!(errors[0], ReadError::Format { line: 1, .. }));
}

#[test]
fn a_dev_tool_log_parses() {
    // Lines as the dev tool's `Log::record` writes them (it builds them with `envelope`).
    let lines = [
        envelope(
            0,
            "session_start",
            json!({ "tool": "fennecpace-dev", "version": "0.1.0" }),
        ),
        envelope(
            12,
            "notification",
            json!({ "characteristic": "treadmill_data", "hex": "0000", "decoder": null }),
        ),
        envelope(
            20,
            "command",
            json!({ "line": "speed 5", "source": "operator" }),
        ),
        envelope(21, "refused", json!({ "reason": "over the cap" })),
        envelope(
            30,
            "session_end",
            json!({ "reason": "quit", "exit_code": 0 }),
        ),
    ];
    let text = lines.join("\n") + "\n";
    let (entries, errors, reader) = read_all(&text);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(reader.skipped(), 4);
    assert_eq!(
        entries[0].record,
        Record::Refused(Refused {
            reason: "over the cap".to_owned(),
            intent: None,
            value_raw: None,
        })
    );
    assert_eq!(entries[0].t_ms, 21);
}

#[test]
fn char_text_round_trips() {
    use fennecpace_ftms::uuid::expand;
    assert_eq!(char_text(expand(0x2ACD)), "0x2acd");
    assert_eq!(char_uuid("0x2acd"), Some(expand(0x2ACD)));
    let custom = 0x1234_5678_9abc_def0_1234_5678_9abc_def0_u128;
    let text = char_text(custom);
    assert_eq!(text, "12345678-9abc-def0-1234-56789abcdef0");
    assert_eq!(char_uuid(&text), Some(custom));
    for bad in [
        "",
        "0x",
        "0x2acdd",
        "0xzzzz",
        "treadmill_data",
        "12345678-9abc",
    ] {
        assert_eq!(char_uuid(bad), None, "{bad}");
    }
}

#[test]
fn hex_bytes_reads_back_what_the_writer_wrote() {
    assert_eq!(hex_bytes(""), Some(Vec::new()));
    assert_eq!(hex_bytes("00"), Some(vec![0x00]));
    assert_eq!(hex_bytes("ff"), Some(vec![0xff]));
    assert_eq!(hex_bytes("FF"), Some(vec![0xff]), "upper case is read too");
    assert_eq!(hex_bytes("0208070a"), Some(vec![0x02, 0x08, 0x07, 0x0a]));
    for bad in ["0", "abc", "0g", "+1", "-1", " 1", "0x01", "é1"] {
        assert_eq!(hex_bytes(bad), None, "{bad:?}");
    }
}

#[test]
fn scrub_is_the_privacy_scrubber() {
    assert_eq!(scrub("lost AA:BB:CC:DD:EE:FF"), "lost redacted");
}

#[test]
fn file_names_at_epoch_on_a_leap_day_and_far_out() {
    assert_eq!(file_name(0), "fennecpace-log-19700101-000000.jsonl");
    assert_eq!(
        file_name(1_709_164_800),
        "fennecpace-log-20240229-000000.jsonl"
    );
    assert_eq!(
        file_name(1_709_251_199),
        "fennecpace-log-20240229-235959.jsonl"
    );
    let far = file_name(u64::MAX);
    assert!(far.starts_with(FILE_PREFIX) && far.ends_with(FILE_SUFFIX));
}

/// A fresh directory under the system temp directory, removed on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("fennecpace-runlog-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn touch(&self, name: &str) {
        std::fs::write(self.0.join(name), b"").unwrap();
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn retention_keeps_the_newest_and_other_files() {
    let dir = TempDir::new();
    for secs in [100, 200, 300, 400] {
        dir.touch(&file_name(secs));
    }
    dir.touch("notes.txt");
    dir.touch("fennecpace-log-old.json");
    let out = purge(&dir.0, Limits::newest(2), 0, None).unwrap();
    assert_eq!(out.deleted.len(), 2);
    assert!(out.failed.is_empty());
    let mut expected = vec![
        file_name(300),
        file_name(400),
        "fennecpace-log-old.json".to_owned(),
        "notes.txt".to_owned(),
    ];
    expected.sort();
    assert_eq!(dir.names(), expected);
}

#[test]
fn retention_never_deletes_the_current_file() {
    let dir = TempDir::new();
    for secs in [100, 200, 300] {
        dir.touch(&file_name(secs));
    }
    let current = dir.0.join(file_name(100));
    let out = purge(&dir.0, Limits::newest(1), 0, Some(&current)).unwrap();
    assert_eq!(out.deleted, [dir.0.join(file_name(200))]);
    assert_eq!(dir.names(), [file_name(100), file_name(300)]);
    // Keeping none still keeps the current file.
    purge(&dir.0, Limits::newest(0), 0, Some(&current)).unwrap();
    assert_eq!(dir.names(), [file_name(100)]);
}

#[test]
fn a_log_name_gives_its_start_back() {
    for secs in [
        0,
        59,
        86_399,
        86_400,
        951_782_400,
        1_797_214_116,
        4_102_444_799,
    ] {
        assert_eq!(started_at(&file_name(secs)), Some(secs), "{secs}");
    }
    // A second log within the same second.
    let second = file_name(1000).replace(".jsonl", "-2.jsonl");
    assert_eq!(started_at(&second), Some(1000));
    for bad in [
        "",
        "notes.txt",
        "fennecpace-log-.jsonl",
        "fennecpace-log-old.jsonl",
        "fennecpace-log-20260101-12000.jsonl",
        "fennecpace-log-20260101-1200000.jsonl",
        "fennecpace-log-20260101x120000.jsonl",
        "fennecpace-log-20261301-120000.jsonl",
        "fennecpace-log-20260431-120000.jsonl",
        "fennecpace-log-20260101-240000.jsonl",
        "fennecpace-log-19691231-235959.jsonl",
        "fennecpace-log-2026010a-120000.jsonl",
    ] {
        assert_eq!(started_at(bad), None, "{bad}");
    }
}

#[test]
fn log_files_lists_the_session_logs_newest_first() {
    let dir = TempDir::new();
    assert!(log_files(&dir.0.join("missing")).unwrap().is_empty());
    dir.touch("report.json");
    std::fs::create_dir(dir.0.join("fennecpace-log-folder.jsonl")).unwrap();
    for (secs, size) in [(100, 1), (300, 3), (200, 2)] {
        std::fs::write(dir.0.join(file_name(secs)), vec![0_u8; size]).unwrap();
    }
    let expected = [(300, 3), (200, 2), (100, 1)].map(|(secs, size)| LogFile {
        name: file_name(secs),
        path: dir.0.join(file_name(secs)),
        size,
    });
    assert_eq!(log_files(&dir.0).unwrap(), expected);
}

#[test]
fn purge_deletes_logs_past_the_age_and_keeps_one_at_it() {
    let dir = TempDir::new();
    let now = 1_000_000;
    for secs in [now - 101, now - 100, now - 1] {
        dir.touch(&file_name(secs));
    }
    // A log from the future has age zero; a name without a time has no age.
    dir.touch(&file_name(now + 50));
    dir.touch("fennecpace-log-old.jsonl");
    let limits = Limits {
        max_age_secs: 100,
        ..Limits::newest(usize::MAX)
    };
    let out = purge(&dir.0, limits, now, None).unwrap();
    assert_eq!(out.deleted, [dir.0.join(file_name(now - 101))]);
    assert_eq!(dir.names().len(), 4);
}

#[test]
fn purge_keeps_the_newest_logs_that_fit_the_total_size() {
    let dir = TempDir::new();
    for secs in [100, 200, 300, 400] {
        std::fs::write(dir.0.join(file_name(secs)), [0_u8; 10]).unwrap();
    }
    let limits = Limits {
        max_total_bytes: 25,
        ..Limits::newest(usize::MAX)
    };
    let out = purge(&dir.0, limits, 0, None).unwrap();
    assert_eq!(out.deleted.len(), 2);
    assert_eq!(dir.names(), [file_name(300), file_name(400)]);
    // Exactly at the total: kept. One octet less: the older one goes.
    let exact = Limits {
        max_total_bytes: 20,
        ..limits
    };
    assert!(purge(&dir.0, exact, 0, None).unwrap().deleted.is_empty());
    let less = Limits {
        max_total_bytes: 19,
        ..limits
    };
    purge(&dir.0, less, 0, None).unwrap();
    assert_eq!(dir.names(), [file_name(400)]);
    // No room at all: everything goes but the current file, whose size still counts.
    std::fs::write(dir.0.join(file_name(500)), [0_u8; 10]).unwrap();
    let none = Limits {
        max_total_bytes: 0,
        ..limits
    };
    let current = dir.0.join(file_name(400));
    purge(&dir.0, none, 0, Some(&current)).unwrap();
    assert_eq!(dir.names(), [file_name(400)]);
}

#[test]
fn once_the_total_is_passed_every_older_log_goes_even_a_small_one() {
    let dir = TempDir::new();
    std::fs::write(dir.0.join(file_name(300)), [0_u8; 10]).unwrap();
    std::fs::write(dir.0.join(file_name(200)), [0_u8; 30]).unwrap();
    std::fs::write(dir.0.join(file_name(100)), [0_u8; 1]).unwrap();
    let limits = Limits {
        max_total_bytes: 20,
        ..Limits::newest(usize::MAX)
    };
    purge(&dir.0, limits, 0, None).unwrap();
    assert_eq!(dir.names(), [file_name(300)]);
}

#[test]
fn retention_with_fewer_than_n_an_empty_or_a_missing_directory() {
    let deleted = |dir: &std::path::Path, keep| {
        purge(dir, Limits::newest(keep), 0, None)
            .unwrap()
            .deleted
            .len()
    };
    let dir = TempDir::new();
    assert_eq!(deleted(&dir.0, 3), 0);
    dir.touch(&file_name(1));
    dir.touch(&file_name(2));
    assert_eq!(deleted(&dir.0, 3), 0);
    assert_eq!(deleted(&dir.0, 2), 0);
    assert_eq!(dir.names().len(), 2);
    assert_eq!(deleted(&dir.0.join("missing"), 1), 0);
}
