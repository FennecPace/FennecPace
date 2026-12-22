//! One stored run as a FIT activity file or a TCX file, for training apps.
//!
//! The file is built on the driver thread ([`export`]) from the run's info and its sample
//! series, and goes out through the [`ReportExporter`] like a check report: a file in the
//! documents or downloads folder on the desktop, the share sheet on Android.
//!
//! # Times
//!
//! The recorder's times (samples, laps) are moving time: they stand still while the run is
//! paused. The files want wall-clock time since the start, pauses included. A run knows its
//! pauses ([`RunInfo::pauses`]: the moving time at which each began and how long it lasted), so
//! a moving time `t` is at wall-clock time `t` plus every pause that began before `t`. A pause
//! that begins exactly at a lap boundary belongs to the lap that follows it (the first lap's
//! start is the run's start, so a pause before the belt first moved is in the first lap); the
//! last lap ends with the run, so a pause after the last step is in the last lap.
//!
//! A run saved before pauses were kept has only its total paused time: its file has no pause
//! events, and its elapsed time equals its moving time (the samples cannot be placed on the
//! wall clock, so the file is written as if the run had not been paused).
//!
//! # Units
//!
//! Speed is stored in 0.01 km/h: m/s = value / 360. Incline in 0.1 %: percent = value / 10.
//! Heart rate: 1 to 255 bpm is written; 0 (no contact) and anything above 255 are left out.

use fennecpace_core::session::{Lap, LapTrigger, Sample, UnixMillis};
use fennecpace_core::units::{Incline, Speed};
use fennecpace_fit as fit;

use crate::export::ReportExporter;
use crate::model::history::{Pause, RunInfo, average_hr};
use crate::model::local_time::UtcOffset;

/// The product name written into the files.
pub const PRODUCT_NAME: &str = "FennecPace";

/// The two file formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunFormat {
    /// FIT activity file (binary).
    Fit,
    /// Training Center XML.
    Tcx,
    /// The app's own run file ([`crate::run_file`]): everything the History shows, the plan
    /// included, for another FennecPace to open.
    Own,
}

impl RunFormat {
    /// File name extension, without the dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Tcx => "tcx",
            Self::Own => crate::run_file::EXTENSION,
        }
    }

    /// MIME type for sharing. FIT has no type every platform knows, so it goes as plain
    /// binary; TCX is XML.
    #[must_use]
    pub const fn mime(self) -> &'static str {
        match self {
            Self::Fit => "application/octet-stream",
            Self::Tcx => "application/xml",
            // JSON, so that chat and mail apps pass it on as a file this app is offered for.
            Self::Own => "application/json",
        }
    }

    /// The format's name for the user.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Fit => "FIT",
            Self::Tcx => "TCX",
            Self::Own => "FennecPace run",
        }
    }
}

/// `fennecpace-run-YYYYMMDD-HHMMSS.fit` (or `.tcx`) after the run's start in its local time,
/// like the app's dates (`...-HHMMSSZ` in UTC when the offset is not known). The file's
/// contents keep UTC as their formats want.
#[must_use]
pub fn file_name(start: UnixMillis, offset: Option<UtcOffset>, format: RunFormat) -> String {
    format!(
        "fennecpace-{}.{}",
        crate::persist::runs::base_name(start, offset),
        format.extension()
    )
}

/// Milliseconds of a duration, saturating.
fn ms(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// The run's pauses in order of their start, or none if they are not known.
fn pauses(info: &RunInfo) -> Vec<Pause> {
    let mut list = info.pauses.clone().unwrap_or_default();
    list.sort_by_key(|p| p.at);
    list
}

/// Wall-clock ms since the start of moving time `t`: `t` plus every pause that began before it.
fn wall(t: std::time::Duration, pauses: &[Pause]) -> u64 {
    pauses
        .iter()
        .take_while(|p| p.at < t)
        .fold(ms(t), |sum, p| sum.saturating_add(ms(p.length)))
}

/// Belt speed in m/s from 0.01 km/h.
#[must_use]
pub fn speed_m_per_s(speed: Speed) -> f64 {
    f64::from(speed.centi_kmh()) / 360.0
}

/// Incline in percent from 0.1 %.
#[must_use]
pub fn incline_percent(incline: Incline) -> f64 {
    f64::from(incline.deci_percent()) / 10.0
}

/// A heart rate as the files take it: 1 to 255 bpm; 0 (no contact) and above 255 are none.
#[must_use]
pub fn heart_rate(bpm: u16) -> Option<u8> {
    u8::try_from(bpm).ok().filter(|&b| b > 0)
}

/// The samples of a lap from `start` (excluded) to `end` (included), moving time; the samples
/// are in time order.
fn lap_samples<'a>(samples: &'a [Sample], lap: &Lap) -> &'a [Sample] {
    let end = lap.start.saturating_add(lap.time);
    let first = samples.partition_point(|s| s.time <= lap.start);
    let last = samples.partition_point(|s| s.time <= end);
    samples.get(first..last).unwrap_or_default()
}

/// The run as the encoder's input. `samples` in time order.
#[must_use]
pub fn activity(info: &RunInfo, samples: &[Sample]) -> fit::Activity {
    let pauses = pauses(info);
    let moving_ms = ms(info.moving_time);
    let paused_ms = pauses
        .iter()
        .fold(0u64, |sum, p| sum.saturating_add(ms(p.length)));
    let total_elapsed_ms = moving_ms.saturating_add(paused_ms);
    let records = samples
        .iter()
        .map(|s| fit::Record {
            t_ms: wall(s.time, &pauses),
            distance_m: f64::from(s.distance.metres()),
            speed_m_per_s: speed_m_per_s(s.speed),
            incline_percent: s.incline.map(incline_percent),
            heart_rate: s.heart_rate.and_then(heart_rate),
            cadence: None,
        })
        .collect();
    let laps = info
        .laps
        .iter()
        .enumerate()
        .map(|(i, lap)| {
            let start_ms = if i == 0 { 0 } else { wall(lap.start, &pauses) };
            let end_ms = if i + 1 == info.laps.len() {
                total_elapsed_ms
            } else {
                wall(lap.start.saturating_add(lap.time), &pauses)
            };
            let own = lap_samples(samples, lap);
            let timer_ms = ms(lap.time);
            let distance_m = f64::from(lap.distance.metres());
            #[allow(clippy::cast_precision_loss, reason = "ms counts stay far below 2^52")]
            let avg_speed_m_per_s = if timer_ms == 0 {
                0.0
            } else {
                distance_m / (timer_ms as f64 / 1000.0)
            };
            let avg = average_hr(own);
            fit::Lap {
                start_ms,
                elapsed_ms: end_ms.saturating_sub(start_ms),
                timer_ms,
                distance_m,
                avg_speed_m_per_s,
                max_speed_m_per_s: own.iter().map(|s| s.speed).max().map_or(0.0, speed_m_per_s),
                avg_heart_rate: u16::try_from(avg).ok().and_then(heart_rate),
                max_heart_rate: own
                    .iter()
                    .filter_map(|s| s.heart_rate.and_then(heart_rate))
                    .max(),
                trigger: match lap.trigger {
                    LapTrigger::Manual | LapTrigger::Step => fit::LapTrigger::Manual,
                    LapTrigger::Auto => fit::LapTrigger::Distance,
                    LapTrigger::End => fit::LapTrigger::SessionEnd,
                },
            }
        })
        .collect();
    let mut wall_ms = 0u64;
    let fit_pauses = pauses
        .iter()
        .map(|p| {
            // The wall-clock start of a pause: its moving time plus the pauses before it.
            let start_ms = ms(p.at).saturating_add(wall_ms);
            wall_ms = wall_ms.saturating_add(ms(p.length));
            fit::Pause {
                start_ms,
                end_ms: start_ms.saturating_add(ms(p.length)),
            }
        })
        .collect();
    fit::Activity {
        start_unix_s: i64::try_from(info.start.0 / 1000).unwrap_or(i64::MAX),
        // FIT's local_timestamp of the activity (its UTC times are unchanged); TCX has none.
        utc_offset_s: info.utc_offset.map(UtcOffset::seconds),
        sport: fit::Sport::TreadmillRun,
        total_elapsed_ms,
        total_timer_ms: moving_ms,
        total_distance_m: f64::from(info.distance.metres()),
        total_ascent_m: info.ascent_m,
        avg_heart_rate: info.avg_hr.and_then(heart_rate),
        max_heart_rate: info.max_hr.and_then(heart_rate),
        calories_kcal: info.kcal,
        laps,
        records,
        pauses: fit_pauses,
        device: fit::Device {
            product_name: PRODUCT_NAME.to_owned(),
            software_version: crate::update::build_version().to_owned(),
        },
    }
}

/// The file's bytes.
///
/// # Errors
///
/// The run's time is outside what the format can hold, in plain words.
pub fn encode(info: &RunInfo, samples: &[Sample], format: RunFormat) -> Result<Vec<u8>, String> {
    if format == RunFormat::Own {
        return crate::run_file::to_text(info, samples).map(String::into_bytes);
    }
    let activity = activity(info, samples);
    match format {
        RunFormat::Own => Err("not an activity file".to_owned()),
        RunFormat::Fit => fit::fit::encode(&activity).map_err(|e| e.to_string()),
        RunFormat::Tcx => fit::tcx::write(&activity)
            .map(String::into_bytes)
            .map_err(|e| e.to_string()),
    }
}

/// Builds the file and hands it to `exporter`. `samples`: the run's series, `None` if it could
/// not be read. Returns what to tell the user: where the file went, or why there is none.
///
/// # Errors
///
/// The series is missing, the run cannot be encoded, or the exporter failed; in plain words.
pub fn export(
    info: &RunInfo,
    samples: Option<&[Sample]>,
    format: RunFormat,
    exporter: &dyn ReportExporter,
) -> Result<String, String> {
    let (name, bytes) = prepare(info, samples, format)?;
    exporter.export_bytes(crate::export::FileKind::Run, &name, &bytes, format.mime())
}

/// The file of [`export`] before it is handed over: its name and its bytes.
///
/// # Errors
///
/// The series is missing or the run cannot be encoded; in plain words.
pub fn prepare(
    info: &RunInfo,
    samples: Option<&[Sample]>,
    format: RunFormat,
) -> Result<(String, Vec<u8>), String> {
    let samples = samples.ok_or("the run's measurements could not be read")?;
    let bytes = encode(info, samples, format)?;
    Ok((file_name(info.start, info.utc_offset, format), bytes))
}

#[cfg(test)]
mod tests;
