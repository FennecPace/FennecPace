//! The user's data in one file, out and back in: settings, saved workouts, saved devices and
//! every stored run with its series.
//!
//! # Format
//!
//! `fennecpace-data-YYYYMMDD-HHMMSS.json` (local time; `...Z` in UTC when the offset is not
//! known), one JSON object:
//!
//! ```json
//! {"format":"fennecpace-data","version":1,"exported-ms":1796801415000,"app-version":"0.1.0",
//!  "settings":{ ...the settings file... },
//!  "workouts":{"version":1,"workouts":[ ... ]},
//!  "devices":{"version":1,"devices":[ ... ]},
//!  "runs":[{"version":1,"id":"...", ...one run file...}, ...]}
//! ```
//!
//! Each part is exactly the content of its own file (`settings.json`, `workouts.json`,
//! `devices.json`, one `runs/run-*.json` per run, newest first), with that file's own version,
//! and is read back by that file's own parser: the settings through
//! [`persist::settings_from_text`], which clamps caps, ramp rate and zones exactly as at start.
//! Unknown keys are ignored as in the files.
//!
//! The file holds the saved devices' ids (so that a device is recognised again after an
//! import on the same phone) and the heart rate of every run: the export says so first.
//!
//! Size: a 1 h run at 1 Hz is about 0.1 MB, so 500 runs of 1 h (the bound) are about 50 MB
//! (`five_hundred_hour_runs_stay_under_sixty_megabytes` measures it). That is one file,
//! written at once; there is no choice to leave the runs out.
//!
//! # Import
//!
//! The whole file is read and checked first ([`parse`]): the format name, a version not newer
//! than [`FORMAT_VERSION`], and every part, every run included. A file that fails anywhere
//! changes nothing. Then ([`apply`] and the model): the settings file is copied to
//! `settings.json.before-import`; the settings and the saved workouts are replaced by the
//! file's; saved devices are merged by id, the file's entry winning ([`merge_devices`]); runs
//! are merged by run id: a run already stored is kept as it is, the others are added, and the
//! [`MAX_RUNS`](crate::model::history::MAX_RUNS) bound drops the oldest beyond it. The model
//! refuses an import while a treadmill is connected or a run is open.
//!
//! The phone transfer's codes ([`crate::transfer`]) go through the same confirmation and
//! [`apply`] with [`Scope::SettingsAndWorkouts`]: settings and workouts are replaced as above
//! (and the settings file copied first), while runs and saved devices are not touched at all,
//! and the device's own heart-rate sensor stays chosen.
//!
//! How the file is picked is the platform's ([`pick::ImportPicker`]): on the desktop the
//! system's file dialog, anywhere on the computer ([`crate::file_dialog`]); where none can be opened the user
//! chooses in the app from the `fennecpace-data-*.json` files in the folders exports go to
//! ([`list_data_files`]); on Android the document the user chooses in the system's picker.
//! Either way it is read and checked by [`pick::open`], and its name is shown before anything
//! is written.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use fennecpace_core::session::UnixMillis;
use fennecpace_core::workout::model::Workout;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::ext::PathExt as _;
use crate::model::history::StoredRun;
use crate::model::local_time::{self, UtcOffset};
use crate::model::saved::{SavedDevice, SavedDevices};
use crate::model::settings::Settings;
use crate::persist::{self, Store, devices, runs, workouts};

/// The `format` of a data file.
pub const FORMAT: &str = "fennecpace-data";

/// The version this app writes and reads.
pub const FORMAT_VERSION: u64 = 1;

/// MIME type of the file.
pub const MIME: &str = "application/json";

/// Largest file read for an import. 500 runs of 24 h would be far bigger; 500 runs of 2 h are
/// about 100 MB.
pub const MAX_IMPORT_BYTES: u64 = 512 * 1024 * 1024;

/// Suffix of the copy of the settings file kept by an import.
pub const BEFORE_IMPORT: &str = ".before-import";

/// `fennecpace-data-YYYYMMDD-HHMMSS.json` for an export at `at`, in local time with `offset`
/// (`...Z` in UTC when it is not known).
#[must_use]
pub fn file_name(at: UnixMillis, offset: Option<UtcOffset>) -> String {
    format!("{FORMAT}-{}.json", local_time::stamp(at, offset))
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct Head<'a> {
    format: &'a str,
    version: u64,
    exported_ms: u64,
    app_version: &'a str,
}

/// What an export wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    /// The file.
    pub bytes: Vec<u8>,
    /// Runs in the file.
    pub runs: usize,
    /// Stored runs whose file could not be read: not in the file.
    pub unreadable: usize,
}

/// The data file for these settings, workouts and devices and every run in `store`.
///
/// # Errors
///
/// Serialisation failed (it does not for these types).
pub fn export(
    settings: &Settings,
    workouts: &[Workout],
    devices: &[SavedDevice],
    store: &runs::Runs,
    at: UnixMillis,
) -> Result<Exported, String> {
    let error = |e: serde_json::Error| e.to_string();
    let head = serde_json::to_string(&Head {
        format: FORMAT,
        version: FORMAT_VERSION,
        exported_ms: at.0,
        app_version: crate::update::build_version(),
    })
    .map_err(error)?;
    // The head without its closing brace; the parts follow.
    let mut out = head.strip_suffix('}').unwrap_or(&head).to_owned();
    out.push_str(",\"settings\":");
    // The agreement to the safety notice belongs to this device: not in the file (and an
    // import ignores one, see the model).
    let settings = Settings {
        safety_notice: 0,
        ..settings.clone()
    };
    out.push_str(&serde_json::to_string(&settings).map_err(error)?);
    out.push_str(",\"workouts\":");
    out.push_str(&workouts::to_text(workouts).map_err(error)?);
    out.push_str(",\"devices\":");
    out.push_str(&devices::to_text(devices).map_err(error)?);
    out.push_str(",\"runs\":[");
    let mut count = 0;
    let mut unreadable = 0;
    for id in store.ids() {
        // One run in memory at a time.
        let Some(run) = store.load_run(id) else {
            unreadable += 1;
            continue;
        };
        if count > 0 {
            out.push(',');
        }
        out.push_str(&runs::to_text(&run).map_err(error)?);
        count += 1;
    }
    out.push_str("]}");
    Ok(Exported {
        bytes: out.into_bytes(),
        runs: count,
        unreadable,
    })
}

#[derive(Deserialize)]
struct Envelope {
    format: String,
    version: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct FileDto {
    settings: Box<RawValue>,
    workouts: Box<RawValue>,
    devices: Box<RawValue>,
    runs: Vec<Box<RawValue>>,
}

/// What an import replaces and adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// A data file: settings and workouts replaced, devices merged, runs added.
    #[default]
    Everything,
    /// The codes of the phone transfer ([`crate::transfer`]): settings (with the zones) and
    /// workouts replaced; this device's runs, saved devices and heart-rate sensor stay as
    /// they are.
    SettingsAndWorkouts,
}

/// A data file that passed every check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFile {
    /// Settings, repaired as at start.
    pub settings: Settings,
    /// Saved workouts, in order.
    pub workouts: Vec<Workout>,
    /// Saved devices.
    pub devices: SavedDevices,
    /// Runs with their series.
    pub runs: Vec<StoredRun>,
    /// What an import of it replaces.
    pub scope: Scope,
}

/// Why a part is not usable: a newer version of its own file, or its parser's error.
fn part<T>(name: &str, parsed: Result<Result<T, u64>, String>) -> Result<T, String> {
    match parsed {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(version)) => Err(format!(
            "its {name} come from a newer FennecPace (version {version})"
        )),
        Err(error) => Err(format!("its {name} cannot be read: {error}")),
    }
}

/// Reads and checks a whole data file. Nothing is written.
///
/// # Errors
///
/// What is wrong with the file, in plain words: not a data file, from a newer version, or a
/// part (settings, workouts, devices, one run) that does not parse.
pub fn parse(text: &str) -> Result<DataFile, String> {
    let envelope: Envelope = serde_json::from_str(text)
        .map_err(|e| format!("this is not a FennecPace data file ({e})"))?;
    if envelope.format == crate::workout_file::FORMAT {
        return Err(
            "this is a FennecPace workout file, not a data file. Import it in \
                    Workouts with Import workouts."
                .to_owned(),
        );
    }
    if envelope.format != FORMAT {
        return Err("this is not a FennecPace data file".to_owned());
    }
    if envelope.version > FORMAT_VERSION {
        return Err(format!(
            "the file comes from a newer FennecPace (version {}); update the app first",
            envelope.version
        ));
    }
    if envelope.version < FORMAT_VERSION {
        return Err(format!("unknown version {}", envelope.version));
    }
    let file: FileDto =
        serde_json::from_str(text).map_err(|e| format!("the file is damaged ({e})"))?;
    let settings = persist::settings_from_text(file.settings.get())
        .map_err(|e| format!("its settings cannot be read: {e}"))?;
    let workouts = part("workouts", workouts::from_text(file.workouts.get()))?;
    let devices = part("devices", devices::from_text(file.devices.get()))?;
    let mut ids = HashSet::new();
    let mut list = Vec::with_capacity(file.runs.len());
    for (i, raw) in file.runs.iter().enumerate() {
        let run = part("runs", runs::from_text(raw.get()))
            .map_err(|e| format!("run {} of {}: {e}", i + 1, file.runs.len()))?;
        if !ids.insert(run.info.id) {
            return Err(format!(
                "run {} of {}: the same run is in the file twice",
                i + 1,
                file.runs.len()
            ));
        }
        list.push(run);
    }
    Ok(DataFile {
        settings,
        workouts,
        devices,
        runs: list,
        scope: Scope::Everything,
    })
}

/// Reads and checks the data file at `path`.
///
/// # Errors
///
/// It cannot be read, is too big, or fails [`parse`].
pub fn read(path: &Path) -> Result<DataFile, String> {
    read_at_most(path, MAX_IMPORT_BYTES)
}

/// Reads and checks the data file at `path` if it has at most `max_bytes`.
///
/// # Errors
///
/// It cannot be read, has more than `max_bytes`, or fails [`parse`].
pub fn read_at_most(path: &Path, max_bytes: u64) -> Result<DataFile, String> {
    let text = path.read_text(
        max_bytes,
        "a data file",
        "this is not a FennecPace data file (not text)",
    )?;
    parse(&text)
}

/// A file found in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Where it is.
    pub path: PathBuf,
    /// When it was last written, if the system tells.
    pub modified: Option<std::time::SystemTime>,
    /// Its size.
    pub bytes: u64,
}

/// Every `fennecpace-data-*.json` file in `folders` (not their subfolders), in no particular
/// order. A folder that cannot be read is skipped. Nothing is opened: the files are read only
/// once one is chosen.
#[must_use]
pub fn list_data_files(folders: &[PathBuf]) -> Vec<Found> {
    let prefix = format!("{FORMAT}-");
    find_files(folders, |name| {
        name.starts_with(&prefix) && name.ends_with(".json")
    })
}

/// The files in `folders` (not their subfolders) with a name `wanted` takes, in no particular
/// order. A folder that cannot be read is skipped. Nothing is opened.
pub(crate) fn find_files(folders: &[PathBuf], wanted: impl Fn(&str) -> bool) -> Vec<Found> {
    folders
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flat_map(|entries| entries.filter_map(Result::ok))
        .filter(|entry| wanted(&entry.file_name().to_string_lossy()))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| Found {
                path: entry.path(),
                modified: meta.modified().ok(),
                bytes: meta.len(),
            })
        })
        .collect()
}

/// Saved devices after an import: the file's entries replace those with the same id, the
/// others are kept; the usual bound and order of [`SavedDevices::from_list`] apply.
#[must_use]
pub fn merge_devices(existing: &[SavedDevice], imported: &[SavedDevice]) -> SavedDevices {
    let mut list: Vec<SavedDevice> = imported.to_vec();
    list.extend(
        existing
            .iter()
            .filter(|d| !imported.iter().any(|i| i.id == d.id))
            .cloned(),
    );
    SavedDevices::from_list(list)
}

/// What [`apply`] did with the runs, and what the model takes over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// Settings to put in force.
    pub settings: Settings,
    /// Saved workouts to put in place of the current ones.
    pub workouts: Vec<Workout>,
    /// Saved devices of the file, to merge.
    pub devices: Vec<SavedDevice>,
    /// Runs in the file.
    pub runs_in_file: usize,
    /// Runs added to the store.
    pub runs_added: usize,
    /// Runs that could not be stored.
    pub runs_failed: usize,
    /// What the import replaces.
    pub scope: Scope,
}

/// The copy an import keeps of the settings file at `path`.
#[must_use]
pub fn before_import_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(BEFORE_IMPORT);
    path.with_file_name(name)
}

/// Keeps a copy of the settings file and adds the file's runs that are not stored yet. The
/// settings, workouts and devices are handed back for the model, which stores them.
///
/// # Errors
///
/// The settings file could not be copied; then nothing was changed.
pub fn apply(store: &mut Store, data: DataFile) -> Result<Imported, String> {
    if let Some(path) = store.path()
        && path.exists()
    {
        fs::copy(path, before_import_path(path))
            .map_err(|e| format!("the current settings could not be backed up: {e}"))?;
    }
    // Only a whole data file brings runs and devices; the phone transfer's codes never do,
    // and whatever such a set might claim, nothing of it reaches the runs or the devices.
    let everything = data.scope == Scope::Everything;
    let runs: &[StoredRun] = if everything { &data.runs } else { &[] };
    let runs_in_file = runs.len();
    let mut saved = Vec::new();
    let mut runs_failed = 0;
    for run in runs {
        if store.runs().contains(run.info.id) {
            continue;
        }
        match store.runs().save(run) {
            Ok(()) => saved.push(run.info.id),
            Err(_) => runs_failed += 1,
        }
    }
    // A run older than the bound's oldest is saved and dropped again at once: not added.
    let runs_added = saved
        .iter()
        .filter(|&&id| store.runs().contains(id))
        .count();
    Ok(Imported {
        settings: data.settings,
        workouts: data.workouts,
        devices: if everything {
            data.devices.list().to_vec()
        } else {
            Vec::new()
        },
        runs_in_file,
        runs_added,
        runs_failed,
        scope: data.scope,
    })
}

/// "12 workouts, 3 devices, 48 runs".
#[must_use]
pub fn counts(workouts: usize, devices: usize, runs: usize) -> String {
    let n = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    format!(
        "{}, {}, {}",
        n(workouts, "workout", "workouts"),
        n(devices, "device", "devices"),
        n(runs, "run", "runs")
    )
}

pub mod pick;

#[cfg(test)]
mod tests;
