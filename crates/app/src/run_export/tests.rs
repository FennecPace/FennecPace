#![expect(
    clippy::expect_used,
    clippy::float_cmp,
    reason = "test code: a failed expectation is a failed test; conversions are exact"
)]

use std::sync::Mutex;
use std::time::Duration;

use fennecpace_core::session::{Correction, RunId};
use fennecpace_core::units::Distance;
use fennecpace_fit::decode::{Msg, decode, of, texts, well_formed};

use super::*;
use crate::model::local_time::UtcOffset;

/// Time, distance, speed, incline and heart rate of a record.
type Row = (u64, f64, f64, Option<f64>, Option<u8>);

/// 2026-12-09 07:30:15 UTC.
const START: u64 = 1_796_801_415_000;
/// Seconds from the FIT epoch to [`START`].
const FIT_START: u32 = 1_796_801_415 - 631_065_600;

// FIT global message numbers.
const LAP: u16 = 19;
const RECORD: u16 = 20;
const EVENT: u16 = 21;
const SESSION: u16 = 18;
const DEVICE_INFO: u16 = 23;

fn sample(secs: u64, heart_rate: Option<u16>, incline: Option<i16>) -> Sample {
    Sample {
        time: Duration::from_secs(secs),
        speed: Speed::from_centi_kmh(1000),
        incline: incline.map(Incline::from_deci_percent),
        distance: Distance::from_metres(u32::try_from(secs * 3).expect("fits")),
        heart_rate,
    }
}

fn info(moving_s: u64) -> RunInfo {
    RunInfo {
        plan: None,
        imported: false,
        id: RunId::from_u128(7),
        start: UnixMillis(START),
        utc_offset: Some(UtcOffset::UTC),
        end: UnixMillis(START + moving_s * 1000),
        name: "Free run".to_owned(),
        workout: None,
        simulated: false,
        moving_time: Duration::from_secs(moving_s),
        paused_time: Duration::ZERO,
        distance: Distance::from_metres(u32::try_from(moving_s * 3).expect("fits")),
        correction: Correction::NONE,
        ascent_m: None,
        kcal: None,
        link_lost: Duration::ZERO,
        max_speed: Speed::from_centi_kmh(1000),
        max_incline: None,
        avg_hr: None,
        max_hr: None,
        laps: Vec::new(),
        pauses: Some(Vec::new()),
    }
}

fn lap(index: u32, trigger: LapTrigger, start_s: u64, time_s: u64) -> Lap {
    Lap {
        index,
        trigger,
        start: Duration::from_secs(start_s),
        time: Duration::from_secs(time_s),
        distance: Distance::from_metres(u32::try_from(time_s * 3).expect("fits")),
    }
}

fn pause(at_s: u64, length_s: u64) -> Pause {
    Pause {
        at: Duration::from_secs(at_s),
        length: Duration::from_secs(length_s),
    }
}

/// Keeps exported files.
#[derive(Debug, Default)]
struct Kept(Mutex<Vec<(String, Vec<u8>, String)>>);

impl ReportExporter for Kept {
    fn export(&self, file_name: &str, contents: &str) -> Result<String, String> {
        self.export_bytes(
            crate::export::FileKind::CheckReport,
            file_name,
            contents.as_bytes(),
            "text/plain",
        )
    }

    fn export_bytes(
        &self,
        _: crate::export::FileKind,
        name: &str,
        bytes: &[u8],
        mime: &str,
    ) -> Result<String, String> {
        self.0
            .lock()
            .expect("lock")
            .push((name.to_owned(), bytes.to_vec(), mime.to_owned()));
        Ok(format!("Kept {name}"))
    }
}

fn fit(info: &RunInfo, samples: &[Sample]) -> Vec<Msg> {
    decode(&encode(info, samples, RunFormat::Fit).expect("encodes"))
}

fn tcx(info: &RunInfo, samples: &[Sample]) -> String {
    let text =
        String::from_utf8(encode(info, samples, RunFormat::Tcx).expect("writes")).expect("utf-8");
    well_formed(&text);
    text
}

/// (seconds since the start, event type) of every timer event.
fn timer_events(msgs: &[Msg]) -> Vec<(u32, u8)> {
    of(msgs, EVENT)
        .iter()
        .filter(|e| e.u8(0) == 0)
        .map(|e| (e.u32(253) - FIT_START, e.u8(1)))
        .collect()
}

#[test]
fn file_names_follow_the_start_in_local_time() {
    let utc = Some(UtcOffset::UTC);
    assert_eq!(
        file_name(UnixMillis(START), utc, RunFormat::Fit),
        "fennecpace-run-20261209-073015.fit"
    );
    assert_eq!(
        file_name(UnixMillis(START + 999), utc, RunFormat::Tcx),
        "fennecpace-run-20261209-073015.tcx"
    );
    assert_eq!(
        file_name(UnixMillis(0), utc, RunFormat::Fit),
        "fennecpace-run-19700101-000000.fit"
    );
    // 07:30:15 UTC is 21:30:15 the day before at -10:00.
    assert_eq!(
        file_name(
            UnixMillis(START),
            UtcOffset::from_seconds(-10 * 3600),
            RunFormat::Fit
        ),
        "fennecpace-run-20261208-213015.fit"
    );
    // Unknown offset: UTC, marked.
    assert_eq!(
        file_name(UnixMillis(START), None, RunFormat::Tcx),
        "fennecpace-run-20261209-073015Z.tcx"
    );
    assert_eq!(RunFormat::Fit.mime(), "application/octet-stream");
    assert_eq!(RunFormat::Tcx.mime(), "application/xml");
}

#[test]
fn the_local_offset_changes_names_not_the_utc_times_inside() {
    let samples: Vec<Sample> = (1..=5).map(|t| sample(t, Some(120), None)).collect();
    let mut local = info(5);
    local.utc_offset = UtcOffset::from_seconds(5 * 3600 + 30 * 60);
    let mut unknown = info(5);
    unknown.utc_offset = None;
    // TCX: UTC times only; the offset changes nothing in the file.
    assert_eq!(
        encode(&local, &samples, RunFormat::Tcx),
        encode(&unknown, &samples, RunFormat::Tcx)
    );
    // FIT: the start stays UTC; only the activity's local_timestamp carries the offset.
    let a = activity(&local, &samples);
    assert_eq!(a.start_unix_s, i64::try_from(START / 1000).expect("fits"));
    assert_eq!(a.utc_offset_s, Some(5 * 3600 + 30 * 60));
    assert_eq!(activity(&unknown, &samples).utc_offset_s, None);
}

#[test]
fn speed_converts_exactly_from_hundredths_of_km_per_hour() {
    assert_eq!(speed_m_per_s(Speed::ZERO), 0.0);
    assert_eq!(speed_m_per_s(Speed::from_centi_kmh(1)), 1.0 / 360.0);
    assert_eq!(speed_m_per_s(Speed::from_centi_kmh(360)), 1.0);
    assert_eq!(speed_m_per_s(Speed::from_centi_kmh(1000)), 1000.0 / 360.0);
    assert_eq!(
        speed_m_per_s(Speed::from_centi_kmh(u16::MAX)),
        65_535.0 / 360.0
    );
}

#[test]
fn incline_converts_exactly_from_tenths_of_a_percent() {
    assert_eq!(incline_percent(Incline::from_deci_percent(0)), 0.0);
    assert_eq!(incline_percent(Incline::from_deci_percent(-15)), -1.5);
    assert_eq!(incline_percent(Incline::from_deci_percent(150)), 15.0);
    assert_eq!(
        incline_percent(Incline::from_deci_percent(i16::MIN)),
        -3276.8
    );
    assert_eq!(
        incline_percent(Incline::from_deci_percent(i16::MAX)),
        3276.7
    );
}

#[test]
fn heart_rate_keeps_1_to_255_and_drops_zero_and_above() {
    assert_eq!(heart_rate(0), None, "no contact");
    assert_eq!(heart_rate(1), Some(1));
    assert_eq!(heart_rate(255), Some(255));
    assert_eq!(heart_rate(256), None, "out of range: left out");
    assert_eq!(heart_rate(u16::MAX), None);
}

#[test]
fn records_carry_the_converted_samples() {
    let samples = [
        sample(1, Some(140), Some(-15)),
        sample(2, Some(0), None),
        sample(3, Some(300), Some(150)),
    ];
    let a = activity(&info(3), &samples);
    let records: Vec<Row> = a
        .records
        .iter()
        .map(|r| {
            (
                r.t_ms,
                r.distance_m,
                r.speed_m_per_s,
                r.incline_percent,
                r.heart_rate,
            )
        })
        .collect();
    let speed = 1000.0 / 360.0;
    assert_eq!(
        records,
        [
            (1000, 3.0, speed, Some(-1.5), Some(140)),
            (2000, 6.0, speed, None, None),
            (3000, 9.0, speed, Some(15.0), None),
        ]
    );
    assert!(a.records.iter().all(|r| r.cadence.is_none()));
    assert_eq!(a.sport, fennecpace_fit::Sport::TreadmillRun);
    assert_eq!(a.device.product_name, "FennecPace");
    assert_eq!(a.device.software_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(a.start_unix_s, 1_796_801_415);
}

#[test]
fn a_run_without_samples_is_one_lap_and_no_records() {
    let run = info(0);
    let msgs = fit(&run, &[]);
    assert!(of(&msgs, RECORD).is_empty());
    assert_eq!(of(&msgs, LAP).len(), 1);
    assert_eq!(of(&msgs, SESSION)[0].u32(7), 0, "elapsed");
    assert_eq!(of(&msgs, SESSION)[0].u32(8), 0, "timer");
    let text = tcx(&run, &[]);
    assert!(texts(&text, "Time").is_empty());
}

#[test]
fn one_sample_is_one_record() {
    let run = info(1);
    let samples = [sample(1, Some(120), Some(10))];
    let msgs = fit(&run, &samples);
    let records = of(&msgs, RECORD);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].u32(253) - FIT_START, 1);
    assert_eq!(records[0].u32(5), 300, "3 m in cm");
    assert_eq!(records[0].u16(6), 2778, "2.777… m/s in mm/s");
    assert_eq!(records[0].u8(3), 120);
    assert_eq!(records[0].i16(9), 100, "1.0 % in 0.01 %");
    let text = tcx(&run, &samples);
    assert_eq!(texts(&text, "Time"), ["2026-12-09T07:30:16Z"]);
    assert_eq!(texts(&text, "Value"), ["120"]);
}

#[test]
fn without_heart_rate_records_have_no_heart_rate_field() {
    let mut run = info(3);
    run.avg_hr = None;
    run.max_hr = None;
    let samples: Vec<Sample> = (1..=3).map(|t| sample(t, None, None)).collect();
    let a = activity(&run, &samples);
    assert_eq!((a.avg_heart_rate, a.max_heart_rate), (None, None));
    let msgs = fit(&run, &samples);
    assert!(of(&msgs, RECORD).iter().all(|r| !r.has(3)), "no heart rate");
    assert!(of(&msgs, RECORD).iter().all(|r| !r.has(9)), "no incline");
    assert_eq!(of(&msgs, SESSION)[0].u8(16), 0xFF, "average invalid");
    let text = tcx(&run, &samples);
    assert!(!text.contains("HeartRateBpm"), "{text}");
}

#[test]
fn incline_absent_in_some_samples_is_left_out_there_only() {
    let samples = [sample(1, None, Some(20)), sample(2, None, None)];
    let msgs = fit(&info(2), &samples);
    let grades: Vec<i16> = of(&msgs, RECORD).iter().map(|r| r.i16(9)).collect();
    assert_eq!(grades, [200, 0x7FFF], "invalid where not reported");
}

#[test]
fn a_paused_run_is_placed_on_the_wall_clock() {
    // 60 s moving: 4 s before the belt moved, 10 s paused after 30 s.
    let mut run = info(60);
    run.paused_time = Duration::from_secs(14);
    run.pauses = Some(vec![pause(0, 4), pause(30, 10)]);
    run.laps = vec![
        lap(0, LapTrigger::Manual, 0, 30),
        lap(1, LapTrigger::End, 30, 30),
    ];
    let samples: Vec<Sample> = (1..=60).map(|t| sample(t, Some(150), None)).collect();
    let a = activity(&run, &samples);
    assert_eq!(a.total_timer_ms, 60_000);
    assert_eq!(a.total_elapsed_ms, 74_000);
    let at = |s: u64| {
        a.records
            .iter()
            .find(|r| r.distance_m == f64::from(u32::try_from(s * 3).expect("fits")))
            .map(|r| r.t_ms)
    };
    assert_eq!(at(1), Some(5000), "after the first pause");
    assert_eq!(
        at(30),
        Some(34_000),
        "the sample at the pause comes before it"
    );
    assert_eq!(at(31), Some(45_000), "after both pauses");
    assert_eq!(at(60), Some(74_000));
    assert_eq!(
        a.pauses,
        [
            fennecpace_fit::Pause {
                start_ms: 0,
                end_ms: 4000
            },
            fennecpace_fit::Pause {
                start_ms: 34_000,
                end_ms: 44_000
            },
        ]
    );
    let laps: Vec<(u64, u64, u64)> = a
        .laps
        .iter()
        .map(|l| (l.start_ms, l.elapsed_ms, l.timer_ms))
        .collect();
    assert_eq!(
        laps,
        [(0, 34_000, 30_000), (34_000, 40_000, 30_000)],
        "the pause at the boundary belongs to the second lap"
    );
    assert_eq!(
        a.laps.iter().map(|l| l.trigger).collect::<Vec<_>>(),
        [
            fennecpace_fit::LapTrigger::Manual,
            fennecpace_fit::LapTrigger::SessionEnd
        ]
    );

    let msgs = fit(&run, &samples);
    assert_eq!(
        timer_events(&msgs),
        [(0, 0), (0, 1), (4, 0), (34, 1), (44, 0), (74, 1)],
        "start, the two pauses, the end"
    );
    let session = of(&msgs, SESSION)[0];
    assert_eq!(session.u32(7), 74_000);
    assert_eq!(session.u32(8), 60_000);
    let text = tcx(&run, &samples);
    assert_eq!(texts(&text, "TotalTimeSeconds"), ["30.000", "30.000"]);
}

#[test]
fn a_pause_at_the_end_is_in_the_last_lap() {
    let mut run = info(10);
    run.pauses = Some(vec![pause(10, 5)]);
    run.laps = vec![lap(0, LapTrigger::End, 0, 10)];
    let a = activity(&run, &[]);
    assert_eq!(a.total_elapsed_ms, 15_000);
    assert_eq!(a.laps[0].elapsed_ms, 15_000);
    assert_eq!(a.laps[0].timer_ms, 10_000);
}

#[test]
fn without_pause_information_the_file_has_no_pauses_and_elapsed_is_moving_time() {
    let mut run = info(60);
    run.paused_time = Duration::from_secs(30);
    run.end = UnixMillis(START + 90_000);
    run.pauses = None;
    let samples: Vec<Sample> = (1..=60).map(|t| sample(t, None, None)).collect();
    let a = activity(&run, &samples);
    assert!(a.pauses.is_empty());
    assert_eq!(a.total_elapsed_ms, 60_000);
    assert_eq!(a.total_timer_ms, 60_000);
    assert_eq!(a.records.last().map(|r| r.t_ms), Some(60_000));
    let msgs = fit(&run, &samples);
    assert_eq!(timer_events(&msgs), [(0, 0), (60, 1)]);
}

#[test]
fn laps_carry_their_own_speed_and_heart_rate() {
    let mut run = info(4);
    run.laps = vec![
        lap(0, LapTrigger::Auto, 0, 2),
        lap(1, LapTrigger::Step, 2, 2),
    ];
    let mut samples = vec![
        sample(1, Some(100), None),
        sample(2, Some(110), None),
        sample(3, Some(150), None),
        sample(4, None, None),
    ];
    samples[2].speed = Speed::from_centi_kmh(1800);
    let a = activity(&run, &samples);
    assert_eq!(a.laps[0].avg_heart_rate, Some(105));
    assert_eq!(a.laps[0].max_heart_rate, Some(110));
    assert_eq!(a.laps[0].max_speed_m_per_s, 1000.0 / 360.0);
    assert_eq!(a.laps[0].avg_speed_m_per_s, 3.0, "6 m in 2 s");
    assert_eq!(a.laps[0].trigger, fennecpace_fit::LapTrigger::Distance);
    assert_eq!(a.laps[1].avg_heart_rate, Some(150));
    assert_eq!(a.laps[1].max_speed_m_per_s, 5.0, "18 km/h");
    assert_eq!(a.laps[1].trigger, fennecpace_fit::LapTrigger::Manual);
    // A lap without time has no average speed.
    run.laps = vec![lap(0, LapTrigger::End, 0, 0)];
    assert_eq!(activity(&run, &samples).laps[0].avg_speed_m_per_s, 0.0);
}

#[test]
fn a_whole_day_at_one_hertz_encodes_in_both_formats() {
    let secs = 86_400;
    let mut run = info(secs);
    run.pauses = Some(vec![pause(43_200, 600)]);
    let samples: Vec<Sample> = (1..=secs).map(|t| sample(t, Some(140), Some(5))).collect();
    let msgs = fit(&run, &samples);
    let records = of(&msgs, RECORD);
    assert_eq!(records.len(), 86_400);
    let last = records.last().expect("records");
    assert_eq!(last.u32(253) - FIT_START, 87_000);
    assert_eq!(last.u32(5), 25_920_000, "259.2 km in cm");
    assert_eq!(of(&msgs, SESSION)[0].u32(7), 87_000_000);
    let text = tcx(&run, &samples);
    assert_eq!(texts(&text, "Time").len(), 86_400);
}

#[test]
fn the_device_names_the_app_and_its_version() {
    let msgs = fit(&info(1), &[sample(1, None, None)]);
    let device = of(&msgs, DEVICE_INFO)[0];
    assert_eq!(device.string(27), "FennecPace");
}

#[test]
fn export_hands_the_file_to_the_exporter_with_its_type() {
    let kept = Kept::default();
    let run = info(2);
    let samples = [sample(1, None, None), sample(2, None, None)];
    let said = export(&run, Some(&samples), RunFormat::Fit, &kept).expect("exported");
    assert_eq!(said, "Kept fennecpace-run-20261209-073015.fit");
    export(&run, Some(&samples), RunFormat::Tcx, &kept).expect("exported");
    let files = kept.0.lock().expect("lock");
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].2, "application/octet-stream");
    assert_eq!(&files[0].1[8..12], b".FIT");
    assert_eq!(files[1].0, "fennecpace-run-20261209-073015.tcx");
    assert_eq!(files[1].2, "application/xml");
    assert!(files[1].1.starts_with(b"<?xml"));
}

#[test]
fn export_without_the_series_or_out_of_range_fails_in_plain_words() {
    let kept = Kept::default();
    assert_eq!(
        export(&info(2), None, RunFormat::Fit, &kept),
        Err("the run's measurements could not be read".to_owned())
    );
    // 1970 is before what FIT can hold; TCX takes it.
    let mut early = info(2);
    early.start = UnixMillis(0);
    assert!(export(&early, Some(&[]), RunFormat::Fit, &kept).is_err());
    assert!(export(&early, Some(&[]), RunFormat::Tcx, &kept).is_ok());
    assert_eq!(kept.0.lock().expect("lock").len(), 1);
}
