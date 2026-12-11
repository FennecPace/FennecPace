#![expect(clippy::expect_used, reason = "test setup with known-good input")]

use super::*;
use crate::decode::{texts, well_formed};
use crate::{Device, Pause};

/// 2026-12-11 08:00:00 UTC.
const START: i64 = 1_796_976_000;

fn record(t_s: u64) -> Record {
    #[allow(clippy::cast_precision_loss)]
    let distance_m = 2.5 * t_s as f64;
    Record {
        t_ms: t_s * 1000,
        distance_m,
        speed_m_per_s: 2.5,
        incline_percent: Some(1.0),
        heart_rate: Some(140),
        cadence: Some(160),
    }
}

fn run(seconds: u64) -> Activity {
    #[allow(clippy::cast_precision_loss)]
    let distance = 2.5 * seconds as f64;
    Activity {
        start_unix_s: START,
        utc_offset_s: None,
        sport: Sport::TreadmillRun,
        total_elapsed_ms: seconds * 1000,
        total_timer_ms: seconds * 1000,
        total_distance_m: distance,
        total_ascent_m: None,
        avg_heart_rate: Some(140),
        max_heart_rate: Some(150),
        calories_kcal: Some(100),
        laps: Vec::new(),
        records: (0..=seconds).map(record).collect(),
        pauses: Vec::new(),
        device: Device {
            product_name: "FennecPace".into(),
            software_version: "0.1.0".into(),
        },
    }
}

#[test]
fn date_time_format() {
    assert_eq!(date_time(0), Ok("1970-01-01T00:00:00Z".into()));
    assert_eq!(date_time(START * 1000), Ok("2026-12-11T08:00:00Z".into()));
    assert_eq!(
        date_time(START * 1000 + 5),
        Ok("2026-12-11T08:00:00.005Z".into())
    );
    assert_eq!(
        date_time(951_782_400_000),
        Ok("2000-02-29T00:00:00Z".into())
    );
    assert_eq!(
        date_time(UNIX_S_MAX * 1000 + 999),
        Ok("9999-12-31T23:59:59.999Z".into())
    );
}

#[test]
fn date_time_limits() {
    assert_eq!(date_time(-1), Err(Error::TimeOutOfRange(-1)));
    assert_eq!(
        date_time((UNIX_S_MAX + 1) * 1000),
        Err(Error::TimeOutOfRange(UNIX_S_MAX + 1))
    );
    assert_eq!(
        date_time(i64::MIN),
        Err(Error::TimeOutOfRange(i64::MIN.div_euclid(1000)))
    );
}

#[test]
fn start_out_of_range_is_an_error() {
    let mut a = run(1);
    a.start_unix_s = i64::MAX;
    assert_eq!(write(&a), Err(Error::TimeOutOfRange(i64::MAX)));
    a.start_unix_s = -10;
    assert_eq!(write(&a), Err(Error::TimeOutOfRange(-10)));
}

#[test]
fn record_out_of_range_is_an_error() {
    let mut a = run(0);
    a.start_unix_s = UNIX_S_MAX;
    assert!(write(&a).is_ok());
    a.records[0].t_ms = 1000;
    assert_eq!(write(&a), Err(Error::TimeOutOfRange(UNIX_S_MAX + 1)));
}

#[test]
fn document_structure() {
    let xml = write(&run(2)).expect("writes");
    let names = well_formed(&xml);
    let head: Vec<&str> = names.iter().take(4).map(String::as_str).collect();
    assert_eq!(
        head,
        ["TrainingCenterDatabase", "Activities", "Activity", "Id"]
    );
    assert!(xml.contains("<Activity Sport=\"Running\">"));
    assert_eq!(texts(&xml, "Id"), ["2026-12-11T08:00:00Z"]);
    assert!(xml.contains("<Lap StartTime=\"2026-12-11T08:00:00Z\">"));
    assert_eq!(texts(&xml, "Time").len(), 3);
    assert_eq!(texts(&xml, "TotalTimeSeconds"), ["2.000"]);
    assert_eq!(texts(&xml, "Calories"), ["100"]);
    assert!(xml.contains("<ns3:Speed>2.500</ns3:Speed><ns3:RunCadence>160</ns3:RunCadence>"));
    assert_eq!(texts(&xml, "Name"), ["FennecPace"]);
    assert_eq!(texts(&xml, "VersionMinor"), ["1"]);
}

#[test]
fn lap_element_order() {
    let xml = write(&run(2)).expect("writes");
    let names = well_formed(&xml);
    let lap = names.iter().position(|n| n == "Lap").expect("lap");
    let order: Vec<&str> = names[lap + 1..]
        .iter()
        .map(String::as_str)
        .filter(|n| {
            ![
                "Value",
                "Trackpoint",
                "Time",
                "DistanceMeters",
                "HeartRateBpm",
            ]
            .contains(n)
        })
        .take(8)
        .collect();
    assert_eq!(
        order,
        [
            "TotalTimeSeconds",
            "MaximumSpeed",
            "Calories",
            "AverageHeartRateBpm",
            "MaximumHeartRateBpm",
            "Intensity",
            "TriggerMethod",
            "Track"
        ]
    );
}

#[test]
fn empty_run_has_one_lap_without_track() {
    let mut a = run(0);
    a.records.clear();
    let xml = write(&a).expect("writes");
    well_formed(&xml);
    assert_eq!(xml.matches("<Lap ").count(), 1);
    assert!(!xml.contains("<Track>"));
}

#[test]
fn one_record() {
    let xml = write(&run(0)).expect("writes");
    well_formed(&xml);
    assert_eq!(xml.matches("<Trackpoint>").count(), 1);
}

#[test]
fn absent_heart_rate_is_left_out() {
    let mut a = run(2);
    for r in &mut a.records {
        r.heart_rate = None;
    }
    a.avg_heart_rate = None;
    a.max_heart_rate = None;
    let xml = write(&a).expect("writes");
    well_formed(&xml);
    assert!(!xml.contains("HeartRateBpm"));
}

#[test]
fn heart_rate_zero_is_left_out() {
    let mut a = run(0);
    a.records[0].heart_rate = Some(0);
    let xml = write(&a).expect("writes");
    assert!(!xml.contains("<HeartRateBpm>"));
}

#[test]
fn cadence_saturates_at_254() {
    let mut a = run(0);
    a.records[0].cadence = Some(255);
    let xml = write(&a).expect("writes");
    assert!(xml.contains("<ns3:RunCadence>254</ns3:RunCadence>"));
}

#[test]
fn odd_numbers() {
    let mut a = run(0);
    a.records[0].distance_m = f64::NAN;
    a.records[0].speed_m_per_s = f64::INFINITY;
    a.total_distance_m = -3.0;
    let xml = write(&a).expect("writes");
    well_formed(&xml);
    assert_eq!(
        texts(&xml, "DistanceMeters"),
        ["0.00"],
        "lap only, record left out"
    );
    assert!(!xml.contains("inf") && !xml.contains("NaN"));
}

#[test]
fn large_distance_is_written_in_full() {
    let mut a = run(0);
    a.records[0].distance_m = 1e9;
    let xml = write(&a).expect("writes");
    assert!(xml.contains("<DistanceMeters>1000000000.00</DistanceMeters>"));
}

#[test]
fn escapes_text() {
    assert_eq!(escape("a&b<c>\"d'"), "a&amp;b&lt;c&gt;&quot;d&apos;");
    assert_eq!(escape("x\u{0}y\u{7}z\tq"), "xyz\tq");
    assert_eq!(escape(""), "");
    let mut a = run(0);
    a.device.product_name = "<Run & \"Go\">\u{1}".into();
    let xml = write(&a).expect("writes");
    well_formed(&xml);
    assert_eq!(texts(&xml, "Name"), ["&lt;Run &amp; &quot;Go&quot;&gt;"]);
}

#[test]
fn unparsable_version_is_zero() {
    let mut a = run(0);
    a.device.software_version = "dev".into();
    let xml = write(&a).expect("writes");
    assert_eq!(texts(&xml, "VersionMajor"), ["0"]);
    a.device.software_version = "70000.1.2".into();
    let xml = write(&a).expect("writes");
    assert_eq!(texts(&xml, "VersionMajor"), ["65535"]);
    assert_eq!(texts(&xml, "BuildMajor"), ["2"]);
}

#[test]
fn walking_is_other() {
    let mut a = run(0);
    a.sport = Sport::TreadmillWalk;
    assert!(write(&a).expect("writes").contains("Sport=\"Other\""));
}

#[test]
fn pause_starts_a_new_track() {
    let mut a = run(10);
    a.total_elapsed_ms = 15_000;
    a.pauses = vec![Pause {
        start_ms: 4000,
        end_ms: 9000,
    }];
    a.records = (0..=4).chain(9..=15).map(record).collect();
    let xml = write(&a).expect("writes");
    well_formed(&xml);
    assert_eq!(xml.matches("<Track>").count(), 2);
    assert_eq!(xml.matches("<Trackpoint>").count(), 12);
}

#[test]
fn records_go_to_their_lap() {
    let mut a = run(9);
    a.laps = vec![
        Lap {
            start_ms: 0,
            elapsed_ms: 5000,
            timer_ms: 5000,
            trigger: LapTrigger::Distance,
            ..Lap::default()
        },
        Lap {
            start_ms: 5000,
            elapsed_ms: 4000,
            timer_ms: 4000,
            trigger: LapTrigger::SessionEnd,
            ..Lap::default()
        },
    ];
    let xml = write(&a).expect("writes");
    well_formed(&xml);
    let laps: Vec<&str> = xml.split("<Lap ").skip(1).collect();
    assert_eq!(laps.len(), 2);
    assert_eq!(laps[0].matches("<Trackpoint>").count(), 5);
    assert_eq!(laps[1].matches("<Trackpoint>").count(), 5);
    assert_eq!(texts(&xml, "TriggerMethod"), ["Distance", "Manual"]);
    assert_eq!(texts(&xml, "Calories"), ["55", "45"]);
}

#[test]
fn calories_split_and_saturate() {
    let lap = |timer_ms| Lap {
        timer_ms,
        ..Lap::default()
    };
    assert_eq!(lap_calories(Some(10), &[lap(1), lap(1), lap(1)]), [3, 3, 4]);
    assert_eq!(lap_calories(None, &[lap(1)]), [0]);
    assert_eq!(lap_calories(Some(7), &[lap(0), lap(0)]), [0, 7]);
    assert_eq!(lap_calories(Some(100_000), &[lap(1)]), [65_535]);
    assert!(lap_calories(Some(5), &[]).is_empty());
}

#[test]
fn three_hours_at_one_hertz() {
    let xml = write(&run(3 * 3600)).expect("writes");
    well_formed(&xml);
    assert_eq!(xml.matches("<Trackpoint>").count(), 10_801);
    assert!(xml.len() < 10_801 * 400, "size {}", xml.len());
}

/// Writes a sample file for checks against the XSD when `FENNECPACE_TCX_SAMPLE` names a path.
#[test]
fn write_sample_when_asked() {
    let Some(path) = std::env::var_os("FENNECPACE_TCX_SAMPLE") else {
        return;
    };
    let mut a = run(20);
    a.total_elapsed_ms = 25_000;
    a.pauses = vec![Pause {
        start_ms: 10_000,
        end_ms: 15_000,
    }];
    a.records = (0..=10).chain(15..=25).map(record).collect();
    a.records[3].heart_rate = None;
    a.device.product_name = "Fennec & <Pace>".into();
    a.laps = vec![
        Lap {
            start_ms: 0,
            elapsed_ms: 12_000,
            timer_ms: 10_000,
            distance_m: 25.0,
            avg_speed_m_per_s: 2.5,
            max_speed_m_per_s: 2.5,
            avg_heart_rate: Some(140),
            max_heart_rate: Some(140),
            trigger: LapTrigger::Distance,
        },
        Lap {
            start_ms: 12_000,
            elapsed_ms: 13_000,
            timer_ms: 10_000,
            distance_m: 25.0,
            trigger: LapTrigger::SessionEnd,
            ..Lap::default()
        },
    ];
    std::fs::write(path, write(&a).expect("writes")).expect("write sample");
}
