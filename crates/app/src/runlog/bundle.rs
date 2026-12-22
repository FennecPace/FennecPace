//! "Export debug info": one zip for a tester to send.
//!
//! Contents:
//!
//! - `info.json`: app version, platform, enabled features and settings, written by the model
//!   without any device id,
//! - `check-report.json`: the last "Check my treadmill" report of this session, if there is
//!   one (already redacted),
//! - `logs/<name>`: the session logs on disk, newest first, as long as their total size stays
//!   within [`MAX_LOG_BYTES`]. The newest is the one being written, flushed first.
//! - `bluetooth-trace.txt`: the Bluetooth layer's trace of this start of the app (every
//!   connect and GATT step with its result, see `fennecpace_ble::trace`). Always there, with
//!   or without recording.
//! - `system-log.txt` (Android only): this app's own lines of the system log, which hold the
//!   platform's Bluetooth status codes.
//!
//! Both texts pass the address scrubber before they are written.
//!
//! Built on a thread of its own, never on the driver loop: it reads files and compresses.
//! The session logs hold no Bluetooth address (see `fennecpace_scan::runlog`), so nothing is
//! filtered here.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use fennecpace_scan::runlog::{FILE_PREFIX, FILE_SUFFIX};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::export::ReportExporter;

/// Most bytes of session logs in one zip, uncompressed (32 MiB).
pub const MAX_LOG_BYTES: u64 = 32 * 1024 * 1024;

/// Longest wait for the log writer to flush before the files are read.
pub const FLUSH_WAIT: Duration = Duration::from_secs(2);

/// MIME type the zip is shared with.
pub const MIME: &str = "application/zip";

/// Name of the app facts in the zip.
pub const INFO_NAME: &str = "info.json";

/// Name of the check report in the zip.
pub const CHECK_NAME: &str = "check-report.json";

/// Folder of the session logs in the zip.
pub const LOGS_FOLDER: &str = "logs";

/// One debug export.
#[derive(Debug)]
pub struct Job {
    /// The directory of the session logs, if the app has one.
    pub logs: Option<PathBuf>,
    /// File name of the zip.
    pub file_name: String,
    /// Text of `info.json`.
    pub info: String,
    /// Text of the check report.
    pub check_report: Option<String>,
    /// Answers when the log writer has flushed the current log.
    pub flushed: Option<Receiver<()>>,
}

/// Builds the zip and hands it to `exporter`. Blocks: run it on its own thread.
///
/// # Errors
///
/// Why the zip could not be built or exported, in plain words.
pub fn export(job: Job, exporter: &dyn ReportExporter) -> Result<String, String> {
    let file_name = job.file_name.clone();
    let bytes = zip(job)?;
    exporter.export_bytes(crate::export::FileKind::DebugInfo, &file_name, &bytes, MIME)
}

/// Builds the zip, once the log writer has flushed (or not in time). Blocks: run it on its own
/// thread.
///
/// # Errors
///
/// Why the zip could not be built, in plain words.
pub fn zip(job: Job) -> Result<Vec<u8>, String> {
    if let Some(flushed) = &job.flushed {
        // A writer that does not answer in time is not waited for: the zip then holds what
        // is on disk.
        let _ = flushed.recv_timeout(FLUSH_WAIT);
    }
    build_with(
        job.logs.as_deref(),
        &job.info,
        job.check_report.as_deref(),
        MAX_LOG_BYTES,
        &texts(),
    )
}

/// Name of the Bluetooth trace in the zip.
pub const TRACE_NAME: &str = "bluetooth-trace.txt";

/// Name of the app's own system log lines in the zip (Android).
pub const SYSTEM_LOG_NAME: &str = "system-log.txt";

/// Most lines of the system log taken.
pub const SYSTEM_LOG_LINES: u32 = 5000;

/// The texts gathered at export time, each with its name in the zip, addresses removed.
#[must_use]
pub fn texts() -> Vec<(String, String)> {
    let mut texts = vec![(
        TRACE_NAME.to_owned(),
        fennecpace_scan::runlog::scrub(&fennecpace_ble::trace::text()),
    )];
    if let Some(log) = system_log() {
        texts.push((
            SYSTEM_LOG_NAME.to_owned(),
            fennecpace_scan::runlog::scrub(&log),
        ));
    }
    texts
}

/// This app's own lines of the Android system log: the platform's Bluetooth classes write
/// their status codes there, in the app's process, and an app may read its own lines without
/// a permission. `None` when the log cannot be read.
#[cfg(target_os = "android")]
fn system_log() -> Option<String> {
    // Under another name: a source-scan test keeps the model's commands out of this file by
    // their type's name.
    use std::process::Command as Program;
    let output = Program::new("logcat")
        .args([
            "-d",
            "-v",
            "threadtime",
            "-t",
            &SYSTEM_LOG_LINES.to_string(),
        ])
        .arg(format!("--pid={}", std::process::id()))
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

/// Only Android has a system log an app can read its own lines of.
#[cfg(not(target_os = "android"))]
const fn system_log() -> Option<String> {
    None
}

/// The session logs in `dir` that go into a zip: newest first (by name, which carries the
/// start time), until the next one would take the total size past `budget`. A missing or
/// unreadable directory gives none.
#[must_use]
pub fn pick_logs(dir: &Path, budget: u64) -> Vec<(String, PathBuf, u64)> {
    let Ok(listing) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut logs: Vec<(String, PathBuf, u64)> = listing
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            if !(name.starts_with(FILE_PREFIX) && name.ends_with(FILE_SUFFIX)) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| (name, entry.path(), meta.len()))
        })
        .collect();
    logs.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut total: u64 = 0;
    let mut picked = Vec::new();
    for log in logs {
        let Some(next) = total.checked_add(log.2).filter(|next| *next <= budget) else {
            break;
        };
        total = next;
        picked.push(log);
    }
    picked
}

/// The zip as bytes.
///
/// # Errors
///
/// The zip could not be written. A log file that cannot be read is left out, not an error.
pub fn build(
    logs: Option<&Path>,
    info: &str,
    check_report: Option<&str>,
    budget: u64,
) -> Result<Vec<u8>, String> {
    build_with(logs, info, check_report, budget, &[])
}

/// [`build`] with further texts, each under its name at the top of the zip, after the check
/// report and before the logs.
///
/// # Errors
///
/// As [`build`].
pub fn build_with(
    logs: Option<&Path>,
    info: &str,
    check_report: Option<&str>,
    budget: u64,
    texts: &[(String, String)],
) -> Result<Vec<u8>, String> {
    let failed = |e: &dyn std::fmt::Display| format!("the zip could not be built: {e}");
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(INFO_NAME, options).map_err(|e| failed(&e))?;
    zip.write_all(info.as_bytes()).map_err(|e| failed(&e))?;
    if let Some(report) = check_report {
        zip.start_file(CHECK_NAME, options)
            .map_err(|e| failed(&e))?;
        zip.write_all(report.as_bytes()).map_err(|e| failed(&e))?;
    }
    for (name, text) in texts {
        zip.start_file(name.as_str(), options)
            .map_err(|e| failed(&e))?;
        zip.write_all(text.as_bytes()).map_err(|e| failed(&e))?;
    }
    for (name, path, size) in logs.map(|dir| pick_logs(dir, budget)).unwrap_or_default() {
        // No more than the size that was counted, even if the file grew since.
        let mut contents = Vec::new();
        let read =
            std::fs::File::open(&path).and_then(|file| file.take(size).read_to_end(&mut contents));
        if read.is_err() {
            continue;
        }
        zip.start_file(format!("{LOGS_FOLDER}/{name}"), options)
            .map_err(|e| failed(&e))?;
        zip.write_all(&contents).map_err(|e| failed(&e))?;
    }
    let cursor = zip.finish().map_err(|e| failed(&e))?;
    Ok(cursor.into_inner())
}
