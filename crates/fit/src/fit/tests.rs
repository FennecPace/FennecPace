#![expect(clippy::expect_used, reason = "test setup with known-good input")]

//! Round trips through a small FIT decoder written for these tests.

use super::*;
use crate::decode::{decode, of};
use crate::{Device, Lap};

/// 2026-12-11 08:00:00 UTC.
const START: i64 = 1_796_976_000;

fn device() -> Device {
    Device {
        product_name: "FennecPace".into(),
        software_version: "0.1.0".into(),
    }
}

fn record(t_s: u64, speed: f64) -> Record {
    #[allow(clippy::cast_precision_loss)]
    let distance_m = speed * t_s as f64;
    Record {
        t_ms: t_s * 1000,
        distance_m,
        speed_m_per_s: speed,
        incline_percent: Some(1.5),
        heart_rate: Some(140),
        cadence: Some(160),
    }
}

fn run(seconds: u64) -> Activity {
    #[allow(clippy::cast_precision_loss)]
    let distance = 2.5 * seconds as f64;
    Activity {
        start_unix_s: START,
        utc_offset_s: Some(3600),
        sport: Sport::TreadmillRun,
        total_elapsed_ms: seconds * 1000,
        total_timer_ms: seconds * 1000,
        total_distance_m: distance,
        total_ascent_m: Some(12),
        avg_heart_rate: Some(140),
        max_heart_rate: Some(150),
        calories_kcal: Some(300),
        laps: Vec::new(),
        records: (0..=seconds).map(|t| record(t, 2.5)).collect(),
        pauses: Vec::new(),
        device: device(),
    }
}

fn fit_start() -> u32 {
    u32::try_from(START - FIT_EPOCH_UNIX_S).expect("in range")
}

#[test]
fn header_layout() {
    let bytes = encode(&run(10)).expect("encodes");
    assert_eq!(bytes[0], 14);
    assert_eq!(bytes[1], 0x20);
    assert_eq!(u16::from_le_bytes([bytes[2], bytes[3]]), 21_223);
    decode(&bytes);
}

#[test]
fn message_order() {
    let msgs = decode(&encode(&run(2)).expect("encodes"));
    let order: Vec<u16> = msgs.iter().map(|m| m.global).collect();
    assert_eq!(
        order,
        [
            mesg::FILE_ID,
            mesg::DEVICE_INFO,
            mesg::EVENT,
            mesg::RECORD,
            mesg::RECORD,
            mesg::RECORD,
            mesg::EVENT,
            mesg::LAP,
            mesg::SESSION,
            mesg::ACTIVITY,
        ]
    );
}

#[test]
fn file_id_and_device_info() {
    let msgs = decode(&encode(&run(1)).expect("encodes"));
    let id = &msgs[0];
    assert_eq!(id.u8(0), 4);
    assert_eq!(id.u16(1), 255);
    assert_eq!(id.u16(2), 0);
    assert_eq!(id.u32(4), fit_start());
    let dev = &msgs[1];
    assert_eq!(dev.u8(0), 0);
    assert_eq!(dev.u16(2), 255);
    // 0.1.0: minor 1 in the hundredths, so 0.01 (minor 10 would be 0.10).
    assert_eq!(dev.u16(5), 1);
    assert_eq!(dev.string(27), "FennecPace");
}

#[test]
fn record_round_trip() {
    let mut a = run(1);
    a.records = vec![Record {
        t_ms: 1500,
        distance_m: 12.345,
        speed_m_per_s: 2.5,
        incline_percent: Some(-1.25),
        heart_rate: Some(141),
        cadence: Some(162),
    }];
    let msgs = decode(&encode(&a).expect("encodes"));
    let r = of(&msgs, mesg::RECORD)[0];
    // Whole seconds: 1.5 s is written as 1 s.
    assert_eq!(r.u32(253), fit_start() + 1);
    assert_eq!(r.u32(5), 1235);
    assert_eq!(r.u16(6), 2500);
    assert_eq!(r.u32(73), 2500);
    assert_eq!(r.i16(9), -125);
    assert_eq!(r.u8(3), 141);
    assert_eq!(r.u8(4), 162);
}

#[test]
fn no_position_fields() {
    let msgs = decode(&encode(&run(3)).expect("encodes"));
    for r in of(&msgs, mesg::RECORD) {
        assert!(!r.has(0) && !r.has(1), "position_lat/long");
    }
}

#[test]
fn empty_run_writes_one_lap_and_no_records() {
    let mut a = run(0);
    a.records.clear();
    a.total_distance_m = 0.0;
    a.avg_heart_rate = None;
    a.max_heart_rate = None;
    let msgs = decode(&encode(&a).expect("encodes"));
    assert!(of(&msgs, mesg::RECORD).is_empty());
    let laps = of(&msgs, mesg::LAP);
    assert_eq!(laps.len(), 1);
    assert_eq!(laps[0].u8(24), 7, "session_end");
    let session = of(&msgs, mesg::SESSION)[0];
    assert_eq!(session.u16(26), 1);
    assert_eq!(session.u32(9), 0);
    assert_eq!(session.u16(14), 0, "average speed without time");
    assert_eq!(of(&msgs, mesg::ACTIVITY).len(), 1);
}

#[test]
fn one_record() {
    let mut a = run(0);
    a.records.truncate(1);
    let msgs = decode(&encode(&a).expect("encodes"));
    assert_eq!(of(&msgs, mesg::RECORD).len(), 1);
}

#[test]
fn absent_heart_rate_is_left_out_of_records_and_invalid_in_totals() {
    let mut a = run(3);
    for r in &mut a.records {
        r.heart_rate = None;
    }
    a.avg_heart_rate = None;
    a.max_heart_rate = None;
    let msgs = decode(&encode(&a).expect("encodes"));
    for r in of(&msgs, mesg::RECORD) {
        assert!(!r.has(3));
    }
    let session = of(&msgs, mesg::SESSION)[0];
    assert_eq!(session.u8(16), 0xFF);
    assert_eq!(session.u8(17), 0xFF);
}

#[test]
fn heart_rate_missing_in_some_records_is_invalid_there() {
    let mut a = run(2);
    a.records[1].heart_rate = None;
    let msgs = decode(&encode(&a).expect("encodes"));
    let records = of(&msgs, mesg::RECORD);
    assert_eq!(records[0].u8(3), 140);
    assert_eq!(records[1].u8(3), 0xFF);
}

#[test]
fn heart_rate_255_saturates_at_254() {
    let mut a = run(0);
    a.records[0].heart_rate = Some(255);
    let msgs = decode(&encode(&a).expect("encodes"));
    assert_eq!(of(&msgs, mesg::RECORD)[0].u8(3), 254);
}

#[test]
fn distance_saturates_at_field_maximum() {
    let mut a = run(0);
    a.records[0].distance_m = 1e12;
    a.total_distance_m = 42_949_672.94;
    let msgs = decode(&encode(&a).expect("encodes"));
    assert_eq!(of(&msgs, mesg::RECORD)[0].u32(5), 0xFFFF_FFFE);
    assert_eq!(of(&msgs, mesg::SESSION)[0].u32(9), 0xFFFF_FFFE);
}

#[test]
fn distance_one_below_maximum_is_exact() {
    let mut a = run(0);
    a.records[0].distance_m = 42_949_672.93;
    let msgs = decode(&encode(&a).expect("encodes"));
    assert_eq!(of(&msgs, mesg::RECORD)[0].u32(5), 0xFFFF_FFFD);
}

#[test]
fn speed_saturates_in_the_u16_field_only() {
    let mut a = run(0);
    a.records[0].speed_m_per_s = 70.0;
    let msgs = decode(&encode(&a).expect("encodes"));
    let r = of(&msgs, mesg::RECORD)[0];
    assert_eq!(r.u16(6), 0xFFFE);
    assert_eq!(r.u32(73), 70_000);
}

#[test]
fn negative_values_become_zero() {
    let mut a = run(0);
    a.records[0].distance_m = -5.0;
    a.records[0].speed_m_per_s = -1.0;
    let msgs = decode(&encode(&a).expect("encodes"));
    let r = of(&msgs, mesg::RECORD)[0];
    assert_eq!(r.u32(5), 0);
    assert_eq!(r.u16(6), 0);
}

#[test]
fn not_a_number_is_invalid() {
    let mut a = run(0);
    a.records[0].distance_m = f64::NAN;
    a.records[0].incline_percent = Some(f64::NAN);
    let msgs = decode(&encode(&a).expect("encodes"));
    let r = of(&msgs, mesg::RECORD)[0];
    assert_eq!(r.u32(5), 0xFFFF_FFFF);
    assert!(!r.has(9), "no valid grade anywhere, field left out");
}

#[test]
fn grade_saturates_both_ways() {
    assert!(matches!(grade(Some(400.0)), Val::I16(32_766)));
    assert!(matches!(grade(Some(-400.0)), Val::I16(-32_768)));
    assert!(matches!(grade(Some(327.66)), Val::I16(32_766)));
    assert!(matches!(grade(None), Val::I16(0x7FFF)));
}

#[test]
fn durations_saturate() {
    assert!(matches!(ms(u64::MAX), Val::U32(0xFFFF_FFFE)));
    assert!(matches!(ms(0xFFFF_FFFE), Val::U32(0xFFFF_FFFE)));
    assert!(matches!(ms(0xFFFF_FFFF), Val::U32(0xFFFF_FFFE)));
    assert!(matches!(ms(0), Val::U32(0)));
}

#[test]
fn calories_and_ascent_saturate() {
    assert!(matches!(u16_opt(Some(70_000)), Val::U16(0xFFFE)));
    assert!(matches!(u16_opt(Some(0xFFFF)), Val::U16(0xFFFE)));
    assert!(matches!(u16_opt(None), Val::U16(0xFFFF)));
}

#[test]
fn date_time_limits() {
    let min = FIT_EPOCH_UNIX_S + i64::from(DATE_TIME_MIN);
    let max = FIT_EPOCH_UNIX_S + i64::from(DATE_TIME_MAX);
    assert_eq!(date_time(min), Ok(DATE_TIME_MIN));
    assert_eq!(date_time(min - 1), Err(Error::TimeOutOfRange(min - 1)));
    assert_eq!(date_time(max), Ok(DATE_TIME_MAX));
    assert_eq!(date_time(max + 1), Err(Error::TimeOutOfRange(max + 1)));
    assert_eq!(date_time(i64::MIN), Err(Error::TimeOutOfRange(i64::MIN)));
    assert_eq!(date_time(0), Err(Error::TimeOutOfRange(0)));
}

#[test]
fn start_before_range_is_an_error() {
    let mut a = run(1);
    a.start_unix_s = 0;
    assert_eq!(encode(&a), Err(Error::TimeOutOfRange(0)));
}

#[test]
fn end_after_range_is_an_error() {
    let max = FIT_EPOCH_UNIX_S + i64::from(DATE_TIME_MAX);
    let mut a = run(0);
    a.start_unix_s = max;
    assert!(encode(&a).is_ok(), "zero length at the last second");
    a.total_elapsed_ms = 1000;
    assert_eq!(encode(&a), Err(Error::TimeOutOfRange(max + 1)));
}

#[test]
fn record_after_range_is_an_error() {
    let max = FIT_EPOCH_UNIX_S + i64::from(DATE_TIME_MAX);
    let mut a = run(0);
    a.start_unix_s = max;
    a.records[0].t_ms = 2000;
    assert_eq!(encode(&a), Err(Error::TimeOutOfRange(max + 2)));
}

#[test]
fn pause_writes_timer_stop_and_start() {
    let mut a = run(10);
    a.total_elapsed_ms = 15_000;
    a.pauses = vec![Pause {
        start_ms: 4000,
        end_ms: 9000,
    }];
    a.records = (0..=4).chain(9..=15).map(|t| record(t, 2.5)).collect();
    let msgs = decode(&encode(&a).expect("encodes"));
    let events: Vec<(u32, u8, u8)> = of(&msgs, mesg::EVENT)
        .iter()
        .map(|e| (e.u32(253) - fit_start(), e.u8(0), e.u8(1)))
        .collect();
    assert_eq!(events, [(0, 0, 0), (4, 0, 1), (9, 0, 0), (15, 0, 1)]);
    // The record at the pause start comes before the stop event.
    let order: Vec<u16> = msgs.iter().map(|m| m.global).collect();
    let stop_at = order
        .iter()
        .enumerate()
        .filter(|(_, g)| **g == mesg::EVENT)
        .nth(1)
        .map(|(i, _)| i)
        .expect("stop");
    assert_eq!(msgs[stop_at - 1].u32(253) - fit_start(), 4);
    let session = of(&msgs, mesg::SESSION)[0];
    assert_eq!(session.u32(7), 15_000);
    assert_eq!(session.u32(8), 10_000);
}

#[test]
fn pause_open_at_the_end_has_no_restart() {
    let mut a = run(5);
    a.total_elapsed_ms = 8000;
    a.pauses = vec![Pause {
        start_ms: 5000,
        end_ms: 8000,
    }];
    let msgs = decode(&encode(&a).expect("encodes"));
    let types: Vec<u8> = of(&msgs, mesg::EVENT).iter().map(|e| e.u8(1)).collect();
    assert_eq!(types, [0, 1, 1]);
}

#[test]
fn laps_are_written_with_index_and_trigger() {
    let mut a = run(20);
    a.laps = vec![
        Lap {
            start_ms: 0,
            elapsed_ms: 10_000,
            timer_ms: 10_000,
            distance_m: 25.0,
            avg_speed_m_per_s: 2.5,
            max_speed_m_per_s: 2.6,
            avg_heart_rate: Some(130),
            max_heart_rate: None,
            trigger: LapTrigger::Distance,
        },
        Lap {
            start_ms: 10_000,
            elapsed_ms: 10_000,
            timer_ms: 10_000,
            distance_m: 25.0,
            trigger: LapTrigger::SessionEnd,
            ..Lap::default()
        },
    ];
    let msgs = decode(&encode(&a).expect("encodes"));
    let laps = of(&msgs, mesg::LAP);
    assert_eq!(laps.len(), 2);
    assert_eq!(laps[0].u16(254), 0);
    assert_eq!(laps[1].u16(254), 1);
    assert_eq!(laps[0].u8(24), 2);
    assert_eq!(laps[1].u8(24), 7);
    assert_eq!(laps[0].u32(2), fit_start());
    assert_eq!(laps[0].u32(253), fit_start() + 10);
    assert_eq!(laps[1].u32(2), fit_start() + 10);
    assert_eq!(laps[0].u32(9), 2500);
    assert_eq!(laps[0].u16(14), 2600);
    assert_eq!(laps[0].u8(15), 130);
    assert_eq!(laps[0].u8(16), 0xFF);
    assert_eq!(laps[0].u8(25), 1);
    assert_eq!(laps[0].u8(39), 1);
    assert_eq!(of(&msgs, mesg::SESSION)[0].u16(26), 2);
}

#[test]
fn session_and_activity_totals() {
    let msgs = decode(&encode(&run(100)).expect("encodes"));
    let s = of(&msgs, mesg::SESSION)[0];
    assert_eq!(s.u32(2), fit_start());
    assert_eq!(s.u32(253), fit_start() + 100);
    assert_eq!(s.u8(5), 1);
    assert_eq!(s.u8(6), 1);
    assert_eq!(s.u32(9), 25_000);
    assert_eq!(s.u16(11), 300);
    assert_eq!(s.u16(14), 2500);
    assert_eq!(s.u16(15), 2500);
    assert_eq!(s.u8(16), 140);
    assert_eq!(s.u8(17), 150);
    assert_eq!(s.u16(22), 12);
    assert_eq!(s.u8(28), 0);
    let act = of(&msgs, mesg::ACTIVITY)[0];
    assert_eq!(act.u16(1), 1);
    assert_eq!(act.u32(0), 100_000);
    assert_eq!(act.u32(5), fit_start() + 100 + 3600);
}

#[test]
fn walking_uses_walking_and_indoor_walking() {
    let mut a = run(1);
    a.sport = Sport::TreadmillWalk;
    let msgs = decode(&encode(&a).expect("encodes"));
    let s = of(&msgs, mesg::SESSION)[0];
    assert_eq!((s.u8(5), s.u8(6)), (11, 27));
}

#[test]
fn unknown_utc_offset_leaves_local_timestamp_invalid() {
    let mut a = run(1);
    a.utc_offset_s = None;
    let msgs = decode(&encode(&a).expect("encodes"));
    assert_eq!(of(&msgs, mesg::ACTIVITY)[0].u32(5), 0xFFFF_FFFF);
}

#[test]
fn records_out_of_order_are_sorted() {
    let mut a = run(3);
    a.records.reverse();
    let msgs = decode(&encode(&a).expect("encodes"));
    let times: Vec<u32> = of(&msgs, mesg::RECORD)
        .iter()
        .map(|r| r.u32(253) - fit_start())
        .collect();
    assert_eq!(times, [0, 1, 2, 3]);
}

#[test]
fn record_definition_is_written_once() {
    let bytes = encode(&run(50)).expect("encodes");
    let defs = bytes[HEADER_LEN..]
        .windows(5)
        .filter(|w| {
            w[0] == 0x40 | LOCAL_RECORD && w[1] == 0 && w[2] == 0 && w[3] == 20 && w[4] == 0
        })
        .count();
    assert_eq!(defs, 1);
}

#[test]
fn three_hours_at_one_hertz() {
    let seconds = 3 * 3600;
    let bytes = encode(&run(seconds)).expect("encodes");
    let msgs = decode(&bytes);
    assert_eq!(of(&msgs, mesg::RECORD).len(), 10_801);
    // Record data: header 1 + timestamp 4 + distance 4 + speed 2 + enhanced speed 4 + heart
    // rate 1 + cadence 1 + grade 2 = 19 bytes.
    assert!(bytes.len() > 10_801 * 19);
    assert!(bytes.len() < 10_801 * 19 + 1024, "size {}", bytes.len());
}

#[test]
fn software_version_parsing() {
    assert_eq!(software_version("0.1.0"), 1);
    assert_eq!(software_version("0.10.0"), 10);
    assert_eq!(software_version("1.23"), 123);
    assert_eq!(software_version("2"), 200);
    assert_eq!(software_version("1.150.0"), 199, "minor above 99 is 99");
    assert_eq!(software_version("655.34"), 0xFFFE);
    assert_eq!(software_version("9999.0"), 0xFFFE, "saturates");
    assert_eq!(software_version(""), 0xFFFF);
    assert_eq!(software_version("dev"), 0xFFFF);
}

#[test]
fn product_name_limits() {
    assert!(fit_string("").is_empty());
    assert_eq!(fit_string("a\0b"), b"ab");
    assert_eq!(fit_string(&"x".repeat(254)).len(), 254);
    assert_eq!(fit_string(&"x".repeat(255)).len(), 254);
    // A two-byte character that would end at byte 255 is dropped whole.
    let text = format!("{}é", "x".repeat(253));
    assert_eq!(fit_string(&text).len(), 253);
}

#[test]
fn long_product_name_round_trips_cut() {
    let mut a = run(0);
    a.device.product_name = "y".repeat(400);
    let msgs = decode(&encode(&a).expect("encodes"));
    assert_eq!(of(&msgs, mesg::DEVICE_INFO)[0].string(27).len(), 254);
}

#[test]
fn empty_product_name_is_a_single_terminator() {
    let mut a = run(0);
    a.device.product_name = String::new();
    let msgs = decode(&encode(&a).expect("encodes"));
    assert_eq!(of(&msgs, mesg::DEVICE_INFO)[0].raw(27), Some(&[0u8][..]));
}

/// Writes a sample file for checks with an external decoder when `FENNECPACE_FIT_SAMPLE` names
/// a path. Does nothing otherwise.
#[test]
fn write_sample_when_asked() {
    let Some(path) = std::env::var_os("FENNECPACE_FIT_SAMPLE") else {
        return;
    };
    let mut a = run(600);
    a.total_elapsed_ms = 660_000;
    a.pauses = vec![Pause {
        start_ms: 300_000,
        end_ms: 360_000,
    }];
    a.records = (0..=300).chain(360..=660).map(|t| record(t, 2.5)).collect();
    std::fs::write(path, encode(&a).expect("encodes")).expect("write sample");
}
