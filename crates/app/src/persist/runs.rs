//! Finished runs on disk: one file per run in `runs/` next to the settings file, named
//! `run-YYYYMMDD-HHMMSS.json` after the run's start in local time (`-2`, `-3`, ... when that
//! name is taken; `run-YYYYMMDD-HHMMSSZ.json` in UTC when the local offset was not known). Files
//! written before names were local are named in UTC without the `Z`; they keep their names.
//! Nothing reads a name: every `.json` file in the folder is a run. One damaged file costs one
//! run; deleting a run is deleting one file.
//!
//! Format, version 1 (compact JSON, one line; shown wrapped):
//!
//! ```json
//! {"version":1,"id":"0000018c2b3a40000000000000000001","start-ms":1796774400000,
//!  "utc-offset-s":3600,"end-ms":1796776300000,"kind":"workout","name":"Hill pyramid",
//!  "workout-id":"00000000000000000000000000000100","simulated":false,
//!  "totals":{"elapsed-ms":1900000,"moving-ms":1800000,"paused-ms":60000,"distance-m":5620,
//!            "ascent-m":96,"avg-speed-centi-kmh":1124,"max-speed-centi-kmh":1250,
//!            "max-incline-deci-percent":80,"avg-hr-bpm":152,"max-hr-bpm":177,
//!            "energy-kcal":402,"link-lost-ms":0},
//!  "correction":{"numerator":1,"denominator":1},
//!  "laps":[{"trigger":"step","start-ms":0,"time-ms":300000,"distance-m":700}],
//!  "pauses":[[0,4000],[900000,56000]],
//!  "series-columns":["time-ms","speed-centi-kmh","incline-deci-percent","distance-m","heart-rate-bpm"],
//!  "series":[[1000,600,null,1,92],[2000,600,null,3,null]]}
//! ```
//!
//! `utc-offset-s` is the offset of local time from UTC at the start where the run was
//! recorded, in seconds east (added later: files without it load, and the app takes the
//! offset from the platform for them; a value beyond ±18 h is ignored the same way). `start-ms`
//! stays the unambiguous instant. `kind` is `free-run` or `workout`; `workout-id`, `ascent-m`, `max-incline-deci-percent`,
//! `avg-hr-bpm`, `max-hr-bpm` and `energy-kcal` are left out when unknown. After a workout,
//! `plan` holds it as it was started: `{"steps-done":7,"steps":12,"completed":false,
//! "blocks":[...]}`, the blocks as `workouts.json` writes them, pace zones already turned into
//! the speeds of that day (added later: files without it load and show no plan; a plan this
//! version cannot read is dropped and the run still loads). `pauses` lists when
//! the run's timers stood still, in order, as `[moving time when it began, length]` in ms; it
//! was added after the first files were written, which have no `pauses` key (only the total
//! `paused-ms` is known for them; they still load). `series` holds the
//! recorder's 1 Hz samples in the order of `series-columns` (`null`: not reported). The
//! totals are what the app showed; `avg-speed-centi-kmh` is written for readers of the file
//! and recomputed from distance and moving time on load.
//!
//! The list at start reads every file but skips its `series` ([`serde::de::IgnoredAny`]): the
//! sample array is scanned, not built. The series of one run is read when it is shown
//! ([`Runs::load_series`]).
//!
//! As for the other files: keys this version does not know are ignored; a file that is not
//! this format is moved aside to `<name>.corrupt` and the other runs still load; a file with a
//! `version` above [`FORMAT_VERSION`] is listed nowhere and never touched (a new run never
//! takes an existing name). A run is written to `<name>.tmp` and renamed, so a run cut off by a
//! kill leaves at most a `.tmp` file, which the next start removes. A deleted run is renamed to
//! `<name>.deleted` until the next delete or until its undo is dismissed (one step of undo);
//! the next start removes it too. While a run is open, `<id>.open` holds a copy of it in the same
//! format, written anew every half minute and removed when the run is saved or thrown away; a copy
//! found at the start is saved as a run ([`Runs::recover`]). `.lock` is held by the app that is
//! open on the folder. Nothing here ever stops the app.
//!
//! A run that could not be saved at its end stays in memory, counts as a stored run and is
//! tried again ([`Runs::save_or_hold`], [`Runs::save_held`]); its `<id>.open` copy, if there is
//! one, stays too, so the next start finds it if it never could be saved.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fennecpace_core::session::{Correction, Lap, LapTrigger, RunId, Sample, UnixMillis};
use fennecpace_core::units::{Distance, Incline, Speed};
use fennecpace_core::workout::model::WorkoutId;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

use super::workouts::{BlockDto, block, block_dto};
use super::{Loaded, TEMP, check_version, file_name, hex, load_with, write_atomic};
use crate::ext::{DurationExt as _, StrExt as _};
use crate::model::history::{MAX_RUNS, Pause, RunInfo, RunPlan, StoredRun};
use crate::model::local_time::{self, UtcOffset};
use crate::workout_file::check_blocks;

/// Directory name inside the settings directory.
pub const DIR_NAME: &str = "runs";

/// The format this version writes and reads.
pub const FORMAT_VERSION: u32 = 1;

/// Suffix of a run deleted but still undoable.
const DELETED: &str = ".deleted";

/// Suffix of the copy of a run that is still open, named by the run's id.
const OPEN: &str = ".open";
/// While it is there, every run is kept ([`Runs::keep_all`]).
const KEEP_ALL: &str = ".keep-all";
/// Held by the running app: another window neither recovers its open run nor cleans up after it.
const LOCK: &str = ".lock";

/// The columns of `series`, in order.
const COLUMNS: [&str; 5] = [
    "time-ms",
    "speed-centi-kmh",
    "incline-deci-percent",
    "distance-m",
    "heart-rate-bpm",
];

/// One sample: time, speed, incline, distance, heart rate.
type Row = (u64, u16, Option<i16>, u32, Option<u16>);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct FileDto<S> {
    version: u32,
    id: String,
    start_ms: u64,
    /// Offset of local time from UTC at the start, seconds east; `None` in files written
    /// before it was kept, or when it was not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    utc_offset_s: Option<i32>,
    end_ms: u64,
    kind: KindDto,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workout_id: Option<String>,
    #[serde(default)]
    simulated: bool,
    /// Read from a run file, not recorded on this device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    imported: bool,
    totals: TotalsDto,
    correction: CorrectionDto,
    laps: Vec<LapDto>,
    /// `[moving time at the start, length]` in ms; `None` in files written before pauses were
    /// kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pauses: Option<Vec<(u64, u64)>>,
    /// The workout as it was started; `None` for a free run and in files written before
    /// plans were kept.
    /// Kept as read: a plan this version cannot make sense of must not cost the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan: Option<serde_json::Value>,
    #[serde(default)]
    series_columns: Vec<String>,
    series: S,
}

/// The plan of a run: the blocks as `workouts.json` writes them.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct PlanDto {
    steps_done: u64,
    steps: u64,
    completed: bool,
    blocks: Vec<BlockDto>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum KindDto {
    FreeRun,
    Workout,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct TotalsDto {
    elapsed_ms: u64,
    moving_ms: u64,
    paused_ms: u64,
    distance_m: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ascent_m: Option<u32>,
    avg_speed_centi_kmh: u16,
    max_speed_centi_kmh: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_incline_deci_percent: Option<i16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avg_hr_bpm: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_hr_bpm: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    energy_kcal: Option<u32>,
    #[serde(default)]
    link_lost_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct CorrectionDto {
    numerator: u32,
    denominator: u32,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum TriggerDto {
    Manual,
    Auto,
    Step,
    End,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct LapDto {
    trigger: TriggerDto,
    start_ms: u64,
    time_ms: u64,
    distance_m: u32,
}

/// More lenient than the workouts' reader: a run is not lost over a short id.
fn parse_hex(text: &str) -> Result<u128, String> {
    if text.is_empty() || text.len() > 32 {
        return Err(format!("bad id {text:?}"));
    }
    u128::from_str_radix(text, 16).map_err(|e| format!("bad id {text:?}: {e}"))
}

/// The run as the file's text.
///
/// # Errors
///
/// Serialisation failed (it does not for these types).
pub fn to_text(run: &StoredRun) -> Result<String, serde_json::Error> {
    let info = &run.info;
    let file = FileDto {
        version: FORMAT_VERSION,
        id: hex(info.id.as_u128()),
        start_ms: info.start.0,
        utc_offset_s: info.utc_offset.map(UtcOffset::seconds),
        end_ms: info.end.0,
        kind: if info.workout.is_some() {
            KindDto::Workout
        } else {
            KindDto::FreeRun
        },
        name: info.name.clone(),
        workout_id: info.workout.map(|w| hex(w.as_u128())),
        simulated: info.simulated,
        imported: info.imported,
        totals: TotalsDto {
            elapsed_ms: info.elapsed().whole_millis(),
            moving_ms: info.moving_time.whole_millis(),
            paused_ms: info.paused_time.whole_millis(),
            distance_m: info.distance.metres(),
            ascent_m: info.ascent_m,
            avg_speed_centi_kmh: info.avg_speed().centi_kmh(),
            max_speed_centi_kmh: info.max_speed.centi_kmh(),
            max_incline_deci_percent: info.max_incline.map(Incline::deci_percent),
            avg_hr_bpm: info.avg_hr,
            max_hr_bpm: info.max_hr,
            energy_kcal: info.kcal,
            link_lost_ms: info.link_lost.whole_millis(),
        },
        correction: CorrectionDto {
            numerator: info.correction.numerator(),
            denominator: info.correction.denominator(),
        },
        laps: info
            .laps
            .iter()
            .map(|l| LapDto {
                trigger: match l.trigger {
                    LapTrigger::Manual => TriggerDto::Manual,
                    LapTrigger::Auto => TriggerDto::Auto,
                    LapTrigger::Step => TriggerDto::Step,
                    LapTrigger::End => TriggerDto::End,
                },
                start_ms: l.start.whole_millis(),
                time_ms: l.time.whole_millis(),
                distance_m: l.distance.metres(),
            })
            .collect(),
        pauses: info.pauses.as_ref().map(|list| {
            list.iter()
                .map(|p| (p.at.whole_millis(), p.length.whole_millis()))
                .collect()
        }),
        plan: info
            .plan
            .as_ref()
            .map(|p| {
                serde_json::to_value(PlanDto {
                    steps_done: p.steps_done,
                    steps: p.steps,
                    completed: p.completed,
                    blocks: p.blocks.iter().map(block_dto).collect(),
                })
            })
            .transpose()?,
        series_columns: COLUMNS.iter().map(|&c| c.to_owned()).collect(),
        series: run
            .samples
            .iter()
            .map(|s| -> Row {
                (
                    s.time.whole_millis(),
                    s.speed.centi_kmh(),
                    s.incline.map(Incline::deci_percent),
                    s.distance.metres(),
                    s.heart_rate,
                )
            })
            .collect::<Vec<Row>>(),
    };
    serde_json::to_string(&file)
}

/// The info of a parsed file.
fn info<S>(file: &FileDto<S>) -> Result<RunInfo, String> {
    let id = RunId::from_u128(parse_hex(&file.id)?);
    let workout = match (&file.kind, &file.workout_id) {
        (_, Some(w)) => Some(WorkoutId::from_u128(parse_hex(w)?)),
        // A workout of unknown id still counts as one by its kind; the id is not needed to
        // show it.
        (KindDto::Workout | KindDto::FreeRun, None) => None,
    };
    let correction = Correction::new(file.correction.numerator, file.correction.denominator)
        .ok_or_else(|| "a correction of zero".to_owned())?;
    let t = &file.totals;
    let laps = file
        .laps
        .iter()
        .enumerate()
        .map(|(i, l)| Lap {
            index: u32::try_from(i).unwrap_or(u32::MAX),
            trigger: match l.trigger {
                TriggerDto::Manual => LapTrigger::Manual,
                TriggerDto::Auto => LapTrigger::Auto,
                TriggerDto::Step => LapTrigger::Step,
                TriggerDto::End => LapTrigger::End,
            },
            start: Duration::from_millis(l.start_ms),
            time: Duration::from_millis(l.time_ms),
            distance: Distance::from_metres(l.distance_m),
        })
        .collect();
    Ok(RunInfo {
        id,
        start: UnixMillis(file.start_ms),
        utc_offset: file.utc_offset_s.and_then(UtcOffset::from_seconds),
        end: UnixMillis(file.end_ms.max(file.start_ms)),
        name: file.name.clone(),
        workout,
        simulated: file.simulated,
        imported: file.imported,
        moving_time: Duration::from_millis(t.moving_ms),
        paused_time: Duration::from_millis(t.paused_ms),
        distance: Distance::from_metres(t.distance_m),
        correction,
        ascent_m: t.ascent_m,
        kcal: t.energy_kcal,
        link_lost: Duration::from_millis(t.link_lost_ms),
        max_speed: Speed::from_centi_kmh(t.max_speed_centi_kmh),
        max_incline: t.max_incline_deci_percent.map(Incline::from_deci_percent),
        avg_hr: t.avg_hr_bpm.filter(|&b| b > 0),
        max_hr: t.max_hr_bpm.filter(|&b| b > 0),
        laps,
        pauses: file.pauses.as_ref().map(|list| {
            list.iter()
                .map(|&(at, length)| Pause {
                    at: Duration::from_millis(at),
                    length: Duration::from_millis(length),
                })
                .collect()
        }),
        // A plan this version cannot read (a block of a later one), or one no editor could have
        // made (an empty or endless group), costs the plan, not the run.
        plan: file.plan.as_ref().and_then(|value| {
            let p: PlanDto = serde_json::from_value(value.clone()).ok()?;
            let blocks: Result<Vec<_>, String> = p.blocks.into_iter().map(block).collect();
            Some(RunPlan {
                blocks: blocks.ok().filter(|b| check_blocks(b).is_ok())?,
                steps_done: p.steps_done,
                steps: p.steps,
                completed: p.completed,
            })
        }),
    })
}

/// Parses a file's text without building its series. `Ok(Err(version))`: a newer format.
fn head_from_text(text: &str) -> Result<Result<RunInfo, u64>, String> {
    if let Err(newer) = check_version(text, FORMAT_VERSION, FORMAT_VERSION)? {
        return Ok(Err(newer));
    }
    let file: FileDto<IgnoredAny> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    info(&file).map(Ok)
}

/// Parses a whole file. `Ok(Err(version))`: a newer format.
pub(crate) fn from_text(text: &str) -> Result<Result<StoredRun, u64>, String> {
    if let Err(newer) = check_version(text, FORMAT_VERSION, FORMAT_VERSION)? {
        return Ok(Err(newer));
    }
    let file: FileDto<Vec<Row>> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let info = info(&file)?;
    let mut samples: Vec<Sample> = file
        .series
        .iter()
        .map(|&(time, speed, incline, distance, heart_rate)| Sample {
            time: Duration::from_millis(time),
            speed: Speed::from_centi_kmh(speed),
            incline: incline.map(Incline::from_deci_percent),
            distance: Distance::from_metres(distance),
            heart_rate,
        })
        .collect();
    // The lap figures look samples up by time: keep them in time order whatever the file says.
    samples.sort_by_key(|s| s.time);
    Ok(Ok(StoredRun { info, samples }))
}

/// The run in the file at `path`; `None` if it cannot be read or is not one of this version.
fn read_run(path: &Path) -> Option<StoredRun> {
    let text = fs::read_to_string(path).ok()?;
    from_text(text.without_bom()).ok()?.ok()
}

/// `run-YYYYMMDD-HHMMSS` for a start time, in local time with the run's offset;
/// `run-YYYYMMDD-HHMMSSZ` in UTC when the offset is not known.
#[must_use]
pub fn base_name(start: UnixMillis, offset: Option<UtcOffset>) -> String {
    format!("run-{}", local_time::stamp(start, offset))
}

/// What went wrong with one file while loading the list.
#[derive(Debug)]
pub enum Problem {
    /// Not this format: moved to the backup, or (if `None`) left where it is.
    Corrupt {
        /// Why.
        error: String,
        /// Where the original now is.
        backup: Option<PathBuf>,
    },
    /// From a newer version: left alone.
    Newer {
        /// The version found.
        version: u64,
    },
    /// Could not be read: left alone.
    Unreadable(io::Error),
    /// The same run id as a file already listed: left alone, not listed.
    Duplicate,
}

/// What loading the list found besides the runs.
#[derive(Debug, Default)]
pub struct Report {
    /// The files that were not listed, and why.
    pub problems: Vec<(PathBuf, Problem)>,
    /// Runs beyond [`MAX_RUNS`] (the oldest): not listed; their files go with the next save.
    pub over_limit: usize,
}

/// The runs directory and which file holds which run.
#[derive(Debug, Clone, Default)]
pub struct Runs {
    dir: Option<PathBuf>,
    /// Every readable run file of this version, by run, with the run's start.
    files: HashMap<RunId, (PathBuf, UnixMillis)>,
    /// The run of the last delete, renamed to `<name>.deleted`: (run, original path, start,
    /// deleted path).
    deleted: Option<(RunId, PathBuf, UnixMillis, PathBuf)>,
    /// The lock file while this instance holds it; the system lets go of it with the process.
    lock: Option<Arc<fs::File>>,
    /// Runs that could not be saved yet.
    held: Vec<StoredRun>,
    /// The run of the last delete, if it was one of them.
    deleted_held: Option<StoredRun>,
    /// No limit to how many are kept: a server has them too.
    keep_all: bool,
}

impl Runs {
    /// The runs in `dir`; `None` keeps them in memory only.
    #[must_use]
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            files: HashMap::new(),
            deleted: None,
            lock: None,
            held: Vec::new(),
            deleted_held: None,
            keep_all: false,
        }
    }

    /// Whether every run is kept, as while the device is in sync with a server, or only the
    /// newest [`MAX_RUNS`]. Remembered in the folder itself: the file of the sync may get lost,
    /// and the next save would then drop the runs beyond the limit.
    pub fn keep_all(&mut self, on: bool) {
        self.keep_all = on;
        let Some(dir) = &self.dir else {
            return;
        };
        let mark = dir.join(KEEP_ALL);
        if !on {
            let _ = fs::remove_file(mark);
        } else if !mark.exists() {
            let _ = fs::create_dir_all(dir).and_then(|()| fs::write(mark, ""));
        }
    }

    /// Whether the folder says that every run is kept.
    #[must_use]
    pub fn keeps_all(&self) -> bool {
        self.dir
            .as_ref()
            .is_some_and(|dir| dir.join(KEEP_ALL).exists())
    }

    /// The most runs kept.
    const fn limit(&self) -> usize {
        if self.keep_all { usize::MAX } else { MAX_RUNS }
    }

    /// The file of a run, if it has one.
    #[must_use]
    pub fn path_of(&self, id: RunId) -> Option<&Path> {
        self.files.get(&id).map(|(path, _)| path.as_path())
    }

    /// Where a run that came from the server is written: a name no other run gets.
    #[must_use]
    pub fn synced_path(dir: &Path, info: &RunInfo) -> PathBuf {
        let base = base_name(info.start, info.utc_offset);
        dir.join(format!("{base}-{}.json", hex(info.id.as_u128())))
    }

    /// Lists a run whose file another thread wrote ([`Self::synced_path`]).
    pub fn adopt(&mut self, info: &RunInfo, path: PathBuf) {
        self.files.entry(info.id).or_insert((path, info.start));
    }

    /// Deletes a run for good. The one kept for undo stays as it is.
    ///
    /// # Errors
    ///
    /// The file could not be removed; the run stays listed.
    pub fn remove(&mut self, id: RunId) -> io::Result<()> {
        self.forget_kept(id);
        self.held.retain(|run| run.info.id != id);
        let Some((path, start)) = self.files.remove(&id) else {
            return Ok(());
        };
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                self.files.insert(id, (path, start));
                Err(e)
            }
            _ => Ok(()),
        }
    }

    /// The directory.
    #[must_use]
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Whether this is the first app on the folder; asks for the lock if it is not held yet.
    /// Where files cannot be locked at all, it counts as the first.
    fn alone(&mut self, dir: &Path) -> bool {
        if self.lock.is_some() {
            return true;
        }
        let Ok(file) = fs::File::create(dir.join(LOCK)) else {
            return true;
        };
        match file.try_lock() {
            Ok(()) => {
                self.lock = Some(Arc::new(file));
                true
            }
            Err(fs::TryLockError::WouldBlock) => false,
            Err(fs::TryLockError::Error(_)) => true,
        }
    }

    fn open_path(dir: &Path, id: RunId) -> PathBuf {
        dir.join(format!("{}{OPEN}", hex(id.as_u128())))
    }

    /// Writes a copy of a run that is still open, in place of the one before.
    ///
    /// # Errors
    ///
    /// Any I/O error; the copy before is then left as it was.
    pub fn keep(&mut self, run: &StoredRun) -> io::Result<()> {
        let Some(dir) = self.dir.clone() else {
            return Ok(());
        };
        let text = to_text(run).map_err(io::Error::other)?;
        fs::create_dir_all(&dir)?;
        self.alone(&dir);
        write_atomic(&Self::open_path(&dir, run.info.id), &text)
    }

    /// Removes the copy of an open run, if there is one.
    pub fn forget_kept(&self, id: RunId) {
        if let Some(dir) = &self.dir {
            let _ = fs::remove_file(Self::open_path(dir, id));
        }
    }

    /// Saves the copies of open runs an earlier session left, because it was cut off or could
    /// not save. Called once, before the list is read. Returns how many runs came back. A copy
    /// that cannot be saved now stays for the next start.
    pub fn recover(&mut self) -> usize {
        let Some(dir) = self.dir.clone() else {
            return 0;
        };
        let Ok(entries) = fs::read_dir(&dir) else {
            return 0;
        };
        let copies: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| file_name(path).ends_with(OPEN))
            .collect();
        if copies.is_empty() || !self.alone(&dir) {
            return 0;
        }
        // Which runs are stored already: the end can come between the save and the clean-up.
        self.load_index();
        let mut count = 0;
        for path in copies {
            let Some(run) = read_run(&path) else {
                // Not a run of this version: left alone, and never listed.
                continue;
            };
            let known = self.files.contains_key(&run.info.id);
            if known || self.save(&run).is_ok() {
                let _ = fs::remove_file(&path);
                count += usize::from(!known);
            }
        }
        count
    }

    /// Reads the list: the info of every run file, newest first, at most [`MAX_RUNS`]. Removes
    /// what an earlier session left half-done (`.tmp`, `.deleted`), unless another window of the
    /// app is open on the folder. Never fails: a missing
    /// directory is an empty list.
    pub fn load_index(&mut self) -> (Vec<RunInfo>, Report) {
        let mut report = Report::default();
        self.files.clear();
        self.deleted = None;
        let Some(dir) = self.dir.clone() else {
            return (Vec::new(), report);
        };
        let Ok(entries) = fs::read_dir(&dir) else {
            return (self.held.iter().map(|r| r.info.clone()).collect(), report);
        };
        let alone = self.alone(&dir);
        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(TEMP) || name.ends_with(DELETED) {
                if alone {
                    let _ = fs::remove_file(&path);
                }
            } else if name.ends_with(".json") {
                paths.push(path);
            }
        }
        // A fixed order, so which of two copies of a run is listed does not depend on the
        // directory.
        paths.sort();
        let mut list: Vec<RunInfo> = Vec::new();
        for path in paths {
            match load_with(&path, head_from_text) {
                Loaded::Read(info) => match self.files.entry(info.id) {
                    Entry::Occupied(_) => report.problems.push((path, Problem::Duplicate)),
                    Entry::Vacant(slot) => {
                        slot.insert((path, info.start));
                        list.push(info);
                    }
                },
                Loaded::Missing => {}
                Loaded::Corrupt { error, backup } => report
                    .problems
                    .push((path, Problem::Corrupt { error, backup })),
                Loaded::Newer { version } => {
                    report.problems.push((path, Problem::Newer { version }));
                }
                Loaded::Unreadable(e) => report.problems.push((path, Problem::Unreadable(e))),
            }
        }
        for run in &self.held {
            if !self.files.contains_key(&run.info.id) {
                list.push(run.info.clone());
            }
        }
        list.sort_by_key(|r| std::cmp::Reverse((r.start, r.id)));
        report.over_limit = list.len().saturating_sub(self.limit());
        list.truncate(self.limit());
        (list, report)
    }

    /// The sample series of a listed run; `None` if it has no file or the file cannot be read.
    #[must_use]
    pub fn load_series(&self, id: RunId) -> Option<Vec<Sample>> {
        self.load_run(id).map(|run| run.samples)
    }

    /// The whole stored run: info, pauses and series; `None` if it has no file or the file
    /// cannot be read.
    #[must_use]
    pub fn load_run(&self, id: RunId) -> Option<StoredRun> {
        if let Some(run) = self.held.iter().find(|run| run.info.id == id) {
            return Some(run.clone());
        }
        let (path, _) = self.files.get(&id)?;
        read_run(path).filter(|run| run.info.id == id)
    }

    /// The ids of every run with a file or still to be saved, newest first.
    #[must_use]
    pub fn ids(&self) -> Vec<RunId> {
        let mut all: Vec<(UnixMillis, RunId)> = self
            .files
            .iter()
            .map(|(id, (_, start))| (*start, *id))
            .chain(self.held.iter().map(|run| (run.info.start, run.info.id)))
            .collect();
        all.sort_by_key(|&key| std::cmp::Reverse(key));
        all.into_iter().map(|(_, id)| id).collect()
    }

    /// Whether this run has a file or is still to be saved.
    #[must_use]
    pub fn contains(&self, id: RunId) -> bool {
        self.files.contains_key(&id) || self.held.iter().any(|run| run.info.id == id)
    }

    /// A free file name starting with `base`.
    fn free_path(dir: &Path, base: &str) -> io::Result<PathBuf> {
        (1..=1000)
            .map(|n| {
                if n == 1 {
                    dir.join(format!("{base}.json"))
                } else {
                    dir.join(format!("{base}-{n}.json"))
                }
            })
            .find(|p| {
                !p.exists()
                    && !p
                        .with_file_name(format!("{}{DELETED}", file_name(p)))
                        .exists()
                    && !p
                        .with_file_name(format!("{}.corrupt", file_name(p)))
                        .exists()
            })
            .ok_or_else(|| io::Error::new(io::ErrorKind::AlreadyExists, "no free file name"))
    }

    /// Saves a new run in a file of its own, then drops the oldest runs beyond [`MAX_RUNS`].
    /// Saving a run that already has a file writes nothing.
    ///
    /// # Errors
    ///
    /// Any I/O error; nothing is then left under a run file name.
    pub fn save(&mut self, run: &StoredRun) -> io::Result<()> {
        let Some(dir) = self.dir.clone() else {
            return Ok(());
        };
        if self.files.contains_key(&run.info.id) {
            return Ok(());
        }
        let text = to_text(run).map_err(io::Error::other)?;
        fs::create_dir_all(&dir)?;
        let path = Self::free_path(&dir, &base_name(run.info.start, run.info.utc_offset))?;
        write_atomic(&path, &text)?;
        self.files.insert(run.info.id, (path, run.info.start));
        self.forget_kept(run.info.id);
        self.trim();
        Ok(())
    }

    /// As [`Self::save`]; a run that cannot be saved is held for [`Self::save_held`], and a
    /// copy of it is left for the next start where that works.
    ///
    /// # Errors
    ///
    /// As [`Self::save`]; the run is held then.
    pub fn save_or_hold(&mut self, run: &StoredRun) -> io::Result<()> {
        self.held.retain(|held| held.info.id != run.info.id);
        self.save(run).inspect_err(|_| {
            // The copy of its last half minute stays if this fails too.
            let _ = self.keep(run);
            self.held.push(run.clone());
        })
    }

    /// Whether a run is still to be saved.
    #[must_use]
    pub const fn holds_unsaved(&self) -> bool {
        !self.held.is_empty()
    }

    /// Tries once more to save the runs held. Returns how many are saved now.
    pub fn save_held(&mut self) -> usize {
        let mut count = 0;
        for run in std::mem::take(&mut self.held) {
            if self.save(&run).is_ok() {
                count += 1;
            } else {
                self.held.push(run);
            }
        }
        count
    }

    /// Deletes the oldest run files beyond [`MAX_RUNS`].
    fn trim(&mut self) {
        let limit = self.limit();
        if self.files.len() <= limit {
            return;
        }
        let mut all: Vec<(UnixMillis, RunId)> = self
            .files
            .iter()
            .map(|(id, (_, start))| (*start, *id))
            .collect();
        all.sort();
        let excess = all.len() - limit;
        for (_, id) in all.into_iter().take(excess) {
            if let Some((path, _)) = self.files.remove(&id) {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Removes the file of the last delete for good.
    pub fn forget_deleted(&mut self) {
        self.deleted_held = None;
        if let Some((_, _, _, deleted)) = self.deleted.take() {
            let _ = fs::remove_file(deleted);
        }
    }

    /// Deletes a run, keeping its file as `<name>.deleted` for one [`Runs::restore`]. A run
    /// kept from an earlier delete is removed for good. A run without a file is no error.
    ///
    /// # Errors
    ///
    /// The rename failed; the run's file is then left as it was.
    pub fn delete(&mut self, id: RunId) -> io::Result<()> {
        // Left if the run could not be saved: it is not wanted back at the next start.
        self.forget_kept(id);
        self.forget_deleted();
        if let Some(index) = self.held.iter().position(|run| run.info.id == id) {
            self.deleted_held = Some(self.held.remove(index));
        }
        let Some((path, start)) = self.files.remove(&id) else {
            return Ok(());
        };
        let deleted = path.with_file_name(format!("{}{DELETED}", file_name(&path)));
        if let Err(e) = fs::rename(&path, &deleted) {
            self.files.insert(id, (path, start));
            return Err(e);
        }
        self.deleted = Some((id, path, start, deleted));
        Ok(())
    }

    /// Brings back the run of the last delete under its old name (or a free one). Where its file
    /// cannot be renamed, the run is saved anew from it, or held for [`Self::save_held`].
    ///
    /// # Errors
    ///
    /// `id` is not the run of the last delete, or its file can neither be renamed nor read; it
    /// can then be tried again.
    pub fn restore(&mut self, id: RunId) -> io::Result<()> {
        if let Some(run) = self.deleted_held.take_if(|run| run.info.id == id) {
            // Back among the runs to be saved, if it still cannot be: that is no failed undo.
            let _ = self.save_or_hold(&run);
            return Ok(());
        }
        let Some((_, path, start, deleted)) = self.deleted.take_if(|(kept, ..)| *kept == id) else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "not the deleted run",
            ));
        };
        // Its old name was taken meanwhile: a free one after the old name.
        let target = match (path.exists(), self.dir.clone()) {
            (true, Some(dir)) => {
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                Self::free_path(&dir, &stem)
            }
            _ => Ok(path.clone()),
        };
        let renamed = target.and_then(|target| fs::rename(&deleted, &target).map(|()| target));
        match renamed {
            Ok(target) => {
                self.files.insert(id, (target, start));
                Ok(())
            }
            // The next start removes the file: the run must not stay in it alone.
            Err(error) => {
                let Some(run) = read_run(&deleted) else {
                    self.deleted = Some((id, path, start, deleted));
                    return Err(error);
                };
                if self.save_or_hold(&run).is_ok() {
                    let _ = fs::remove_file(&deleted);
                }
                Ok(())
            }
        }
    }

    /// Deletes every listed run for good, and the one kept for undo. Files that are not runs
    /// of this version (corrupt backups, newer versions) are left.
    ///
    /// # Errors
    ///
    /// The first file that could not be removed; the others are removed all the same.
    pub fn delete_all(&mut self) -> io::Result<()> {
        self.forget_deleted();
        for run in std::mem::take(&mut self.held) {
            self.forget_kept(run.info.id);
        }
        // Copies of runs that could not be saved are runs too.
        if let Some(dir) = self.dir.clone()
            && self.alone(&dir)
            && let Ok(entries) = fs::read_dir(&dir)
        {
            for path in entries.flatten().map(|entry| entry.path()) {
                if file_name(&path).ends_with(OPEN) && read_run(&path).is_some() {
                    let _ = fs::remove_file(path);
                }
            }
        }
        let mut first = Ok(());
        for (_, (path, _)) in self.files.drain() {
            if let Err(e) = fs::remove_file(&path)
                && e.kind() != io::ErrorKind::NotFound
                && first.is_ok()
            {
                first = Err(e);
            }
        }
        first
    }

    /// How many run files are known.
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether no run file is known.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;
    use crate::persist::tests::temp_dir;

    /// 2026-12-09 07:30:15 UTC.
    const START: u64 = 1_796_801_415_000;

    fn sample(secs: u64, heart_rate: Option<u16>) -> Sample {
        Sample {
            time: Duration::from_secs(secs),
            speed: Speed::from_centi_kmh(1000),
            incline: secs
                .is_multiple_of(2)
                .then(|| Incline::from_deci_percent(-15)),
            distance: Distance::from_metres(u32::try_from(secs * 3).expect("fits")),
            heart_rate,
        }
    }

    /// A run of `secs` samples starting `offset_s` after [`START`].
    fn run(n: u128, offset_s: u64, secs: u64) -> StoredRun {
        let samples: Vec<Sample> = (1..=secs).map(|t| sample(t, Some(140))).collect();
        let start = UnixMillis(START + offset_s * 1000);
        StoredRun {
            info: RunInfo {
                plan: None,
                imported: false,
                id: RunId::from_u128(n),
                start,
                utc_offset: Some(UtcOffset::UTC),
                end: UnixMillis(start.0 + secs * 1000 + 5000),
                name: "Hill «pyramid»".to_owned(),
                workout: Some(WorkoutId::from_u128(0x100)),
                simulated: false,
                moving_time: Duration::from_secs(secs),
                paused_time: Duration::from_secs(5),
                distance: Distance::from_metres(u32::try_from(secs * 3).expect("fits")),
                correction: Correction::new(1035, 1000).expect("non-zero"),
                ascent_m: Some(12),
                kcal: Some(40),
                link_lost: Duration::from_millis(1500),
                max_speed: Speed::from_centi_kmh(1000),
                max_incline: Some(Incline::from_deci_percent(-15)),
                avg_hr: Some(140),
                max_hr: Some(140),
                laps: vec![Lap {
                    index: 0,
                    trigger: LapTrigger::Step,
                    start: Duration::ZERO,
                    time: Duration::from_secs(secs),
                    distance: Distance::from_metres(u32::try_from(secs * 3).expect("fits")),
                }],
                pauses: Some(vec![
                    Pause {
                        at: Duration::ZERO,
                        length: Duration::from_millis(3500),
                    },
                    Pause {
                        at: Duration::from_secs(secs),
                        length: Duration::from_millis(1500),
                    },
                ]),
            },
            samples,
        }
    }

    fn store() -> (PathBuf, Runs) {
        let dir = temp_dir().join(DIR_NAME);
        (dir.clone(), Runs::new(Some(dir)))
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .map(|e| {
                e.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.retain(|name| name != LOCK && name != KEEP_ALL);
        names.sort();
        names
    }

    #[test]
    fn a_run_round_trips_with_its_series() {
        let (dir, mut runs) = store();
        let saved = run(1, 0, 90);
        runs.save(&saved).expect("saved");
        assert_eq!(files(&dir), ["run-20261209-073015.json"]);
        let mut again = Runs::new(Some(dir));
        let (list, report) = again.load_index();
        assert!(report.problems.is_empty());
        assert_eq!(list, std::slice::from_ref(&saved.info));
        assert_eq!(again.load_series(saved.info.id), Some(saved.samples));
    }

    #[test]
    fn the_file_is_versioned_with_kebab_keys_and_compact_rows() {
        let text = to_text(&run(1, 0, 2)).expect("text");
        for key in [
            "\"version\":1",
            "\"id\":\"00000000000000000000000000000001\"",
            "\"start-ms\":1796801415000",
            "\"kind\":\"workout\"",
            "\"workout-id\":\"00000000000000000000000000000100\"",
            "\"simulated\":false",
            "\"moving-ms\":2000",
            "\"elapsed-ms\":7000",
            "\"avg-speed-centi-kmh\":1080",
            "\"energy-kcal\":40",
            "\"ascent-m\":12",
            "\"link-lost-ms\":1500",
            "\"correction\":{\"numerator\":1035,\"denominator\":1000}",
            "\"trigger\":\"step\"",
            "\"series-columns\":[\"time-ms\",\"speed-centi-kmh\",\"incline-deci-percent\",\"distance-m\",\"heart-rate-bpm\"]",
            "\"series\":[[1000,1000,null,3,140],[2000,1000,-15,6,140]]",
        ] {
            assert!(text.contains(key), "{key} missing in {text}");
        }
        assert!(!text.contains('\n'), "one line");
    }

    #[test]
    fn pauses_are_written_as_pairs_and_read_back() {
        let saved = run(1, 0, 90);
        let text = to_text(&saved).expect("text");
        assert!(
            text.contains("\"pauses\":[[0,3500],[90000,1500]]"),
            "{text}"
        );
        let Ok(Ok(loaded)) = from_text(&text) else {
            panic!("readable");
        };
        assert_eq!(loaded.info.pauses, saved.info.pauses);
        // A run without pauses has an empty list, which is not the same as an unknown one.
        let mut none = run(2, 0, 2);
        none.info.pauses = Some(Vec::new());
        let text = to_text(&none).expect("text");
        assert!(text.contains("\"pauses\":[]"), "{text}");
        let Ok(Ok(loaded)) = from_text(&text) else {
            panic!("readable");
        };
        assert_eq!(loaded.info.pauses, Some(Vec::new()));
    }

    #[test]
    fn a_file_written_before_pauses_were_kept_still_loads() {
        let mut old = run(1, 0, 2);
        old.info.pauses = None;
        let text = to_text(&old).expect("text");
        assert!(!text.contains("pauses"), "{text}");
        let (dir, mut runs) = store();
        fs::create_dir_all(&dir).expect("made");
        fs::write(dir.join("old.json"), &text).expect("written");
        let (list, report) = runs.load_index();
        assert!(report.problems.is_empty(), "{report:?}");
        assert_eq!(list.first().map(|r| r.pauses.clone()), Some(None));
        assert_eq!(
            list.first().map(|r| r.paused_time),
            Some(Duration::from_secs(5))
        );
    }

    fn with_plan() -> StoredRun {
        let mut run = run(1, 0, 3);
        run.info.plan = Some(RunPlan {
            blocks: "5:00@6:00 + 2x(3x(1:00@4:00 + 1:00@6:00) + 2:00@6:30)"
                .parse::<fennecpace_core::workout::quick::QuickEntry>()
                .map(|q| q.blocks)
                .unwrap_or_default(),
            steps_done: 15,
            steps: 15,
            completed: true,
        });
        run
    }

    #[test]
    fn the_plan_of_a_run_round_trips_and_is_in_the_list() {
        let (dir, mut runs) = store();
        let run = with_plan();
        assert!(run.info.plan.as_ref().is_some_and(|p| p.blocks.len() == 2));
        runs.save(&run).expect("saved");
        let mut again = Runs::new(Some(dir));
        let (list, report) = again.load_index();
        assert!(report.problems.is_empty());
        assert_eq!(list[0].plan, run.info.plan);
        assert_eq!(again.load_run(run.info.id), Some(run));
    }

    #[test]
    fn a_run_without_a_plan_writes_no_plan_key() {
        let text = to_text(&run(1, 0, 3)).expect("text");
        assert!(!text.contains("\"plan\""), "{text}");
        assert!(!text.contains("\"imported\""), "{text}");
    }

    #[test]
    fn a_plan_this_version_cannot_read_costs_the_plan_not_the_run() {
        let text = to_text(&with_plan()).expect("text");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        for plan in [
            serde_json::json!({"steps-done": 1, "steps": 2, "completed": false,
                               "blocks": [{"later-kind": {"x": 1}}]}),
            serde_json::json!({"steps-done": 1, "steps": 2, "completed": false,
                               "blocks": [{"repeat": {"count": 0, "skip-last-recovery": false, "steps": []}}]}),
            // No group may run without steps, however often.
            serde_json::json!({"steps-done": 1, "steps": 2, "completed": false,
                               "blocks": [{"repeat": {"count": 65535, "skip-last-recovery": false, "steps": []}}]}),
            serde_json::json!({"steps-done": 1, "steps": 2, "completed": false, "blocks": []}),
            serde_json::json!("not a plan"),
            serde_json::json!(null),
        ] {
            let mut file = value.clone();
            file["plan"] = plan.clone();
            let back = from_text(&file.to_string())
                .expect("a file")
                .expect("this version");
            assert_eq!(back.info.plan, None, "{plan}");
            assert_eq!(back.samples.len(), 3);
        }
    }

    #[test]
    fn an_imported_run_says_so_in_its_file() {
        let mut run = run(1, 0, 3);
        run.info.imported = true;
        let text = to_text(&run).expect("text");
        assert!(text.contains("\"imported\":true"), "{text}");
        let back = from_text(&text).expect("a file").expect("this version");
        assert!(back.info.imported);
    }

    #[test]
    fn a_simulated_free_run_says_so() {
        let mut free = run(1, 0, 2);
        free.info.workout = None;
        free.info.simulated = true;
        let text = to_text(&free).expect("text");
        assert!(text.contains("\"kind\":\"free-run\""), "{text}");
        assert!(text.contains("\"simulated\":true"), "{text}");
        assert!(!text.contains("workout-id"), "{text}");
        let (dir, mut runs) = store();
        runs.save(&free).expect("saved");
        let (list, _) = Runs::new(Some(dir)).load_index();
        assert!(list.first().expect("one").simulated);
    }

    #[test]
    fn a_missing_or_empty_directory_is_an_empty_list() {
        let (dir, mut runs) = store();
        let (list, report) = runs.load_index();
        assert!(list.is_empty());
        assert!(report.problems.is_empty());
        assert!(!dir.exists(), "loading creates nothing");
        fs::create_dir_all(&dir).expect("made");
        assert!(runs.load_index().0.is_empty());
        let (list, _) = Runs::new(None).load_index();
        assert!(list.is_empty());
    }

    #[test]
    fn without_a_directory_nothing_is_written() {
        let mut runs = Runs::new(None);
        runs.save(&run(1, 0, 2)).expect("nothing to do");
        assert!(runs.is_empty());
        assert_eq!(runs.load_series(RunId::from_u128(1)), None);
    }

    #[test]
    fn runs_list_newest_first() {
        let (dir, mut runs) = store();
        runs.save(&run(1, 0, 2)).expect("saved");
        runs.save(&run(2, 3600, 2)).expect("saved");
        runs.save(&run(3, 60, 2)).expect("saved");
        let (list, _) = Runs::new(Some(dir)).load_index();
        let ids: Vec<u128> = list.iter().map(|r| r.id.as_u128()).collect();
        assert_eq!(ids, [2, 3, 1]);
    }

    #[test]
    fn a_taken_file_name_gets_a_number() {
        let (dir, mut runs) = store();
        runs.save(&run(1, 0, 2)).expect("saved");
        runs.save(&run(2, 0, 2)).expect("saved");
        runs.save(&run(3, 0, 2)).expect("saved");
        assert_eq!(
            files(&dir),
            [
                "run-20261209-073015-2.json",
                "run-20261209-073015-3.json",
                "run-20261209-073015.json",
            ]
        );
        assert_eq!(Runs::new(Some(dir)).load_index().0.len(), 3);
    }

    #[test]
    fn saving_a_run_twice_writes_one_file() {
        let (dir, mut runs) = store();
        runs.save(&run(1, 0, 2)).expect("saved");
        runs.save(&run(1, 0, 2)).expect("saved");
        assert_eq!(files(&dir).len(), 1);
    }

    #[test]
    fn exactly_the_limit_is_kept_and_one_more_drops_the_oldest() {
        let (dir, mut runs) = store();
        for n in 0..MAX_RUNS {
            runs.save(&run(n as u128, n as u64, 1)).expect("saved");
        }
        assert_eq!(files(&dir).len(), MAX_RUNS);
        let (list, report) = Runs::new(Some(dir.clone())).load_index();
        assert_eq!(list.len(), MAX_RUNS);
        assert_eq!(report.over_limit, 0);
        // One past: the oldest run (id 0, the earliest start) goes with its file.
        runs.save(&run(9999, 99_999, 1)).expect("saved");
        assert_eq!(files(&dir).len(), MAX_RUNS);
        assert_eq!(runs.len(), MAX_RUNS);
        assert!(
            !files(&dir).contains(&base_name(UnixMillis(START), Some(UtcOffset::UTC)).add_json())
        );
        let (list, _) = Runs::new(Some(dir)).load_index();
        assert!(list.iter().all(|r| r.id.as_u128() != 0));
        assert_eq!(list.first().map(|r| r.id.as_u128()), Some(9999));
    }

    trait AddJson {
        fn add_json(self) -> String;
    }

    impl AddJson for String {
        fn add_json(self) -> String {
            self + ".json"
        }
    }

    #[test]
    fn more_files_than_the_limit_list_the_newest() {
        let (dir, mut runs) = store();
        for n in 0..=MAX_RUNS {
            runs.save(&run(n as u128, n as u64, 1)).expect("saved");
        }
        // The store trimmed to the limit; put one extra file back by hand.
        fs::write(
            dir.join("run-extra.json"),
            to_text(&run(77_777, 0, 1)).expect("text"),
        )
        .expect("written");
        let (list, report) = Runs::new(Some(dir)).load_index();
        assert_eq!(list.len(), MAX_RUNS);
        assert_eq!(report.over_limit, 1);
        assert!(
            list.iter().all(|r| r.id.as_u128() != 77_777),
            "oldest not listed"
        );
    }

    #[test]
    fn with_keep_all_one_more_than_the_limit_stays_until_it_is_off() {
        let (dir, mut runs) = store();
        runs.keep_all(true);
        for n in 0..=MAX_RUNS {
            runs.save(&run(n as u128, n as u64, 1)).expect("saved");
        }
        assert_eq!(files(&dir).len(), MAX_RUNS + 1);
        let (list, report) = runs.load_index();
        assert_eq!(list.len(), MAX_RUNS + 1);
        assert_eq!(report.over_limit, 0);

        // Off: the oldest is not listed, and goes with the next save.
        runs.keep_all(false);
        let (list, report) = runs.load_index();
        assert_eq!(list.len(), MAX_RUNS);
        assert_eq!(report.over_limit, 1);
        assert_eq!(files(&dir).len(), MAX_RUNS + 1);
        runs.save(&run(9999, 99_999, 1)).expect("saved");
        assert_eq!(files(&dir).len(), MAX_RUNS);
        assert!(!runs.contains(RunId::from_u128(0)));
        assert!(!runs.contains(RunId::from_u128(1)));
        assert!(runs.contains(RunId::from_u128(2)));
    }

    /// Writes a run as the sync does, without listing it.
    fn write_synced(dir: &Path, run: &StoredRun) -> PathBuf {
        let path = Runs::synced_path(dir, &run.info);
        write_atomic(&path, to_text(run).expect("text")).expect("written");
        path
    }

    #[test]
    fn a_synced_run_has_a_name_of_its_own_in_the_folder() {
        let (dir, _) = store();
        for (n, name) in [
            (
                0,
                "run-20261209-073015-00000000000000000000000000000000.json",
            ),
            (
                u128::MAX,
                "run-20261209-073015-ffffffffffffffffffffffffffffffff.json",
            ),
        ] {
            let mut info = run(n, 0, 1).info;
            // What another device wrote has no part in the name.
            info.name = "../../outside".to_owned();
            assert_eq!(Runs::synced_path(&dir, &info), dir.join(name));
        }
    }

    #[test]
    fn that_all_are_kept_is_remembered_in_the_folder() {
        let (dir, mut runs) = store();
        assert!(!runs.keeps_all());
        runs.keep_all(true);
        assert!(Runs::new(Some(dir.clone())).keeps_all());
        assert!(Runs::new(Some(dir.clone())).load_index().0.is_empty());
        runs.keep_all(false);
        assert!(!Runs::new(Some(dir)).keeps_all());
        assert!(!Runs::new(None).keeps_all());
    }

    #[test]
    fn an_id_that_is_no_number_never_becomes_a_file_name() {
        use crate::sync::records::run_id;
        use fennecpace_sync::protocol::{Key, kind};
        for bad in [
            String::new(),
            "..".to_owned(),
            "/".to_owned(),
            format!("../{}", "0".repeat(29)),
            format!("/{}", "0".repeat(31)),
            format!("+{}", "0".repeat(31)),
        ] {
            assert_eq!(run_id(&Key::new(kind::RUN, bad.as_str())), None, "{bad:?}");
        }
    }

    #[test]
    fn an_adopted_run_is_listed_and_read() {
        let (dir, mut runs) = store();
        let synced = run(1, 0, 2);
        let path = write_synced(&dir, &synced);
        assert!(!runs.contains(synced.info.id));
        runs.adopt(&synced.info, path.clone());
        assert_eq!(runs.path_of(synced.info.id), Some(path.as_path()));
        assert_eq!(runs.ids(), [synced.info.id]);
        assert_eq!(runs.load_run(synced.info.id), Some(synced));
    }

    #[test]
    fn adopting_a_run_that_has_a_file_keeps_that_file() {
        let (dir, mut runs) = store();
        let own = run(1, 0, 2);
        runs.save(&own).expect("saved");
        let path = write_synced(&dir, &own);
        runs.adopt(&own.info, path);
        assert_eq!(
            runs.path_of(own.info.id),
            Some(dir.join("run-20261209-073015.json").as_path())
        );
        assert_eq!(runs.len(), 1);
    }

    #[test]
    fn adopting_a_run_whose_file_is_missing_reads_nothing() {
        let (dir, mut runs) = store();
        let lost = run(1, 0, 2);
        runs.adopt(&lost.info, Runs::synced_path(&dir, &lost.info));
        assert!(runs.contains(lost.info.id));
        assert_eq!(runs.load_run(lost.info.id), None);
    }

    #[test]
    fn remove_takes_the_file_and_a_missing_one_is_no_error() {
        let (dir, mut runs) = store();
        let id = RunId::from_u128(1);
        runs.save(&run(1, 0, 2)).expect("saved");
        runs.remove(id).expect("removed");
        assert!(!runs.contains(id));
        assert!(files(&dir).is_empty(), "no copy for an undo");
        runs.remove(id).expect("not listed any more");

        let lost = run(2, 0, 2);
        runs.adopt(&lost.info, Runs::synced_path(&dir, &lost.info));
        runs.remove(lost.info.id).expect("no file");
        assert!(!runs.contains(lost.info.id));
    }

    #[test]
    fn a_run_whose_file_cannot_be_removed_stays_listed() {
        let (dir, mut runs) = store();
        let stuck = run(1, 0, 2);
        // A folder is not removed as a file.
        let path = Runs::synced_path(&dir, &stuck.info);
        fs::create_dir_all(&path).expect("made");
        runs.adopt(&stuck.info, path.clone());
        assert!(runs.remove(stuck.info.id).is_err());
        assert_eq!(runs.path_of(stuck.info.id), Some(path.as_path()));
    }

    #[test]
    fn remove_leaves_the_run_kept_for_undo() {
        let (_, mut runs) = store();
        runs.save(&run(1, 0, 2)).expect("saved");
        runs.save(&run(2, 60, 2)).expect("saved");
        runs.delete(RunId::from_u128(1)).expect("deleted");
        runs.remove(RunId::from_u128(2)).expect("removed");
        runs.restore(RunId::from_u128(1)).expect("restored");
        assert_eq!(runs.ids(), [RunId::from_u128(1)]);
    }

    #[test]
    fn a_held_run_that_is_removed_is_not_saved_later() {
        let (dir, mut runs) = blocked();
        let lost = run(1, 0, 2);
        assert!(runs.save_or_hold(&lost).is_err());
        runs.remove(lost.info.id).expect("removed");
        assert!(!runs.holds_unsaved());
        fs::remove_file(&dir).expect("out of the way");
        assert_eq!(runs.save_held(), 0);
    }

    #[test]
    fn a_corrupt_file_is_moved_aside_and_the_others_load() {
        let (dir, mut runs) = store();
        runs.save(&run(1, 0, 3)).expect("saved");
        let text = to_text(&run(2, 60, 3)).expect("text");
        let cut = text.get(..text.len() / 2).expect("half");
        fs::write(dir.join("run-20261209-073115.json"), cut).expect("written");
        fs::write(dir.join("run-garbage.json"), [0xFF, 0xFE]).expect("written");
        fs::write(dir.join("run-empty.json"), "").expect("written");
        fs::write(
            dir.join("run-zero.json"),
            text.replace("\"numerator\":1035", "\"numerator\":0"),
        )
        .expect("written");
        let (list, report) = Runs::new(Some(dir.clone())).load_index();
        assert_eq!(list.len(), 1);
        assert_eq!(report.problems.len(), 4);
        assert!(report.problems.iter().all(|(_, p)| matches!(
            p,
            Problem::Corrupt {
                backup: Some(_),
                ..
            }
        )));
        assert_eq!(
            fs::read_to_string(dir.join("run-20261209-073115.json.corrupt")).expect("kept"),
            cut
        );
        // The backups are not runs: the next load finds the same one run and no problem.
        let (list, report) = Runs::new(Some(dir)).load_index();
        assert_eq!(list.len(), 1);
        assert!(report.problems.is_empty());
    }

    #[test]
    fn a_newer_file_is_left_alone_and_never_overwritten() {
        let (dir, mut runs) = store();
        fs::create_dir_all(&dir).expect("made");
        let name = format!(
            "{}.json",
            base_name(UnixMillis(START), Some(UtcOffset::UTC))
        );
        let text = r#"{"version":2,"anything":"new"}"#;
        fs::write(dir.join(&name), text).expect("written");
        let (list, report) = runs.load_index();
        assert!(list.is_empty());
        assert!(matches!(
            report.problems.as_slice(),
            [(_, Problem::Newer { version: 2 })]
        ));
        // A new run starting the same second takes another name.
        runs.save(&run(1, 0, 2)).expect("saved");
        assert_eq!(fs::read_to_string(dir.join(&name)).expect("kept"), text);
        runs.delete_all().expect("deleted");
        assert_eq!(fs::read_to_string(dir.join(&name)).expect("kept"), text);
    }

    #[test]
    fn version_zero_and_a_missing_version_are_corrupt() {
        let (dir, mut runs) = store();
        fs::create_dir_all(&dir).expect("made");
        fs::write(dir.join("a.json"), r#"{"version":0}"#).expect("written");
        fs::write(dir.join("b.json"), r#"{"id":"1"}"#).expect("written");
        let (_, report) = runs.load_index();
        assert_eq!(report.problems.len(), 2);
        assert!(dir.join("a.json.corrupt").exists());
        assert!(dir.join("b.json.corrupt").exists());
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let (dir, mut runs) = store();
        fs::create_dir_all(&dir).expect("made");
        let text = to_text(&run(1, 0, 2)).expect("text").replacen(
            "\"version\":1,",
            "\"version\":1,\"colour\":\"red\",\"extra\":{\"a\":[1,2]},",
            1,
        );
        let text = text.replace(
            "\"trigger\":\"step\",",
            "\"trigger\":\"step\",\"cadence\":1,",
        );
        fs::write(dir.join("hand.json"), text).expect("written");
        let (list, report) = runs.load_index();
        assert!(report.problems.is_empty(), "{report:?}");
        assert_eq!(list.len(), 1);
        assert_eq!(
            runs.load_series(RunId::from_u128(1)).map(|s| s.len()),
            Some(2)
        );
    }

    #[test]
    fn a_run_cut_off_comes_back_once() {
        let (dir, mut runs) = store();
        assert_eq!(runs.recover(), 0, "no folder yet");
        runs.keep(&run(1, 0, 30)).expect("kept");
        runs.keep(&run(1, 0, 60)).expect("kept again");
        assert_eq!(runs.load_index().0.len(), 0, "an open run is not listed");
        // The app is gone, and its lock with it.
        drop(runs);
        let mut next = Runs::new(Some(dir.clone()));
        assert_eq!(next.recover(), 1);
        assert_eq!(next.load_index().0.len(), 1);
        let samples = next.load_series(RunId::from_u128(1)).expect("samples");
        assert_eq!(samples.len(), 60, "the newest copy");
        assert_eq!(next.recover(), 0);
        assert!(files(&dir).iter().all(|name| !name.ends_with(OPEN)));
    }

    #[test]
    fn a_copy_goes_with_the_save_the_discard_and_delete_all() {
        let (_, mut runs) = store();
        for end in 0..4 {
            runs.keep(&run(1, 0, 30)).expect("kept");
            match end {
                0 => runs.save(&run(1, 0, 31)).expect("saved"),
                1 => runs.forget_kept(RunId::from_u128(1)),
                2 => runs.delete(RunId::from_u128(1)).expect("deleted"),
                _ => runs.delete_all().expect("deleted"),
            }
            assert_eq!(runs.recover(), 0, "{end}");
        }
    }

    #[test]
    fn a_copy_of_a_run_that_was_saved_is_no_second_run() {
        let (dir, mut runs) = store();
        runs.keep(&run(1, 0, 30)).expect("kept");
        let copy = Runs::open_path(&dir, RunId::from_u128(1));
        let text = fs::read_to_string(&copy).expect("copy");
        runs.save(&run(1, 0, 40)).expect("saved");
        // Cut off between the save and the clean-up.
        fs::write(&copy, text).expect("written");
        assert_eq!(runs.recover(), 0);
        assert_eq!(runs.load_index().0.len(), 1);
        assert!(!copy.exists());
        // One that cannot be read is no run, and stops nothing.
        fs::write(&copy, "{").expect("written");
        assert_eq!(runs.recover(), 0);
    }

    #[test]
    fn a_second_window_leaves_the_open_run_of_the_first_alone() {
        let (dir, mut first) = store();
        first.keep(&run(1, 0, 30)).expect("kept");
        first.save(&run(2, 100, 5)).expect("saved");
        first.delete(RunId::from_u128(2)).expect("deleted");
        let mut second = Runs::new(Some(dir));
        assert_eq!(second.recover(), 0);
        second.load_index();
        first.restore(RunId::from_u128(2)).expect("still there");
        drop(first);
        assert_eq!(second.recover(), 1);
    }

    /// A store whose folder cannot be made: a file has its place.
    fn blocked() -> (PathBuf, Runs) {
        let (dir, runs) = store();
        fs::write(&dir, "in the way").expect("written");
        (dir, runs)
    }

    #[test]
    fn a_run_that_could_not_be_saved_is_held_and_saved_later() {
        let (dir, mut runs) = blocked();
        let lost = run(1, 0, 40);
        assert!(runs.save_or_hold(&lost).is_err());
        assert!(runs.holds_unsaved());
        // It counts as stored: the list, the export and the series have it.
        assert_eq!(runs.load_index().0, std::slice::from_ref(&lost.info));
        assert!(runs.contains(lost.info.id));
        assert_eq!(runs.ids(), [lost.info.id]);
        assert_eq!(runs.load_run(lost.info.id).as_ref(), Some(&lost));
        assert_eq!(runs.save_held(), 0, "still blocked");
        assert!(runs.holds_unsaved());

        fs::remove_file(&dir).expect("out of the way");
        assert_eq!(runs.save_held(), 1);
        assert!(!runs.holds_unsaved());
        assert_eq!(files(&dir), ["run-20261209-073015.json"]);
        assert_eq!(Runs::new(Some(dir)).load_index().0.len(), 1);
    }

    #[test]
    fn a_held_run_can_be_deleted_and_brought_back() {
        let (dir, mut runs) = blocked();
        let lost = run(1, 0, 40);
        let id = lost.info.id;
        assert!(runs.save_or_hold(&lost).is_err());
        runs.delete(id).expect("deleted");
        assert!(!runs.contains(id) && !runs.holds_unsaved());
        runs.restore(id).expect("back");
        assert!(runs.holds_unsaved());
        runs.delete(id).expect("deleted");
        runs.forget_deleted();
        assert!(runs.restore(id).is_err());
        assert!(runs.save_or_hold(&lost).is_err());
        runs.delete_all().expect("nothing on disk");
        fs::remove_file(&dir).expect("out of the way");
        assert_eq!(runs.save_held(), 0);
        assert!(files(&dir).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_run_that_never_could_be_saved_leaves_its_copy_for_the_next_start() {
        let (dir, mut runs) = store();
        let lost = run(1, 0, 40);
        // Every name a run could take is a folder that holds something: only the copy fits.
        let taken = dir.join("run-20261209-073015.json.tmp");
        fs::create_dir_all(taken.join("full")).expect("made");
        assert!(runs.save_or_hold(&lost).is_err());
        drop(runs);
        fs::remove_dir_all(&taken).expect("out of the way");
        let mut next = Runs::new(Some(dir));
        assert_eq!(next.recover(), 1);
        assert_eq!(next.load_run(lost.info.id).as_ref(), Some(&lost));
    }

    #[test]
    fn a_second_file_of_the_same_run_is_not_listed() {
        let (dir, mut runs) = store();
        runs.save(&run(1, 0, 2)).expect("saved");
        fs::copy(
            dir.join("run-20261209-073015.json"),
            dir.join("run-20261209-073015-copy.json"),
        )
        .expect("copied");
        let (list, report) = Runs::new(Some(dir)).load_index();
        assert_eq!(list.len(), 1);
        assert!(matches!(
            report.problems.as_slice(),
            [(_, Problem::Duplicate)]
        ));
    }

    #[test]
    fn delete_keeps_one_run_for_undo() {
        let (dir, mut runs) = store();
        runs.save(&run(1, 0, 2)).expect("saved");
        runs.save(&run(2, 60, 2)).expect("saved");
        runs.delete(RunId::from_u128(1)).expect("deleted");
        assert_eq!(
            files(&dir),
            [
                "run-20261209-073015.json.deleted",
                "run-20261209-073115.json"
            ]
        );
        runs.restore(RunId::from_u128(1)).expect("restored");
        assert_eq!(
            files(&dir),
            ["run-20261209-073015.json", "run-20261209-073115.json"]
        );
        assert_eq!(
            runs.load_series(RunId::from_u128(1)).map(|s| s.len()),
            Some(2)
        );
        // Only the last delete can be undone: a second delete removes the first for good.
        runs.delete(RunId::from_u128(1)).expect("deleted");
        runs.delete(RunId::from_u128(2)).expect("deleted");
        assert_eq!(files(&dir), ["run-20261209-073115.json.deleted"]);
        assert!(runs.restore(RunId::from_u128(1)).is_err());
        runs.forget_deleted();
        assert!(files(&dir).is_empty());
        // Deleting a run without a file is nothing.
        runs.delete(RunId::from_u128(42)).expect("nothing");
    }

    /// Sets whether files can be made, renamed and removed in `dir`.
    #[cfg(unix)]
    fn set_writable(dir: &Path, on: bool) {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = if on { 0o755 } else { 0o555 };
        fs::set_permissions(dir, fs::Permissions::from_mode(mode)).expect("set");
    }

    #[cfg(unix)]
    #[test]
    fn an_undo_whose_file_cannot_be_renamed_does_not_lose_the_run() {
        let (dir, mut runs) = store();
        let wanted = run(1, 0, 40);
        let id = wanted.info.id;
        runs.save(&wanted).expect("saved");
        runs.delete(id).expect("deleted");
        set_writable(&dir, false);
        runs.restore(id).expect("held");
        assert!(runs.holds_unsaved());
        assert_eq!(runs.load_run(id).as_ref(), Some(&wanted));
        set_writable(&dir, true);
        assert_eq!(runs.save_held(), 1);
        let (list, _) = Runs::new(Some(dir)).load_index();
        assert_eq!(list, [wanted.info]);
    }

    #[cfg(unix)]
    #[test]
    fn an_undo_whose_file_can_be_neither_renamed_nor_read_can_be_tried_again() {
        let (dir, mut runs) = store();
        let id = RunId::from_u128(1);
        runs.save(&run(1, 0, 2)).expect("saved");
        runs.delete(id).expect("deleted");
        let deleted = dir.join("run-20261209-073015.json.deleted");
        let text = fs::read_to_string(&deleted).expect("read");
        fs::write(&deleted, "for now").expect("written");
        set_writable(&dir, false);
        assert!(runs.restore(id).is_err());
        set_writable(&dir, true);
        fs::write(&deleted, text).expect("written");
        runs.restore(id).expect("restored");
        assert!(runs.load_run(id).is_some());
    }

    #[test]
    fn a_run_file_with_a_byte_order_mark_is_listed_and_read() {
        let (dir, mut runs) = store();
        let saved = run(1, 0, 2);
        fs::create_dir_all(&dir).expect("made");
        let text = to_text(&saved).expect("text");
        fs::write(dir.join("edited.json"), format!("\u{feff}{text}")).expect("written");
        assert_eq!(runs.load_index().0.len(), 1);
        assert_eq!(runs.load_run(saved.info.id), Some(saved));
    }

    #[test]
    fn delete_all_leaves_an_open_copy_of_a_newer_version() {
        let (dir, mut runs) = store();
        runs.keep(&run(1, 0, 2)).expect("kept");
        let newer = dir.join("00000000000000000000000000000002.open");
        fs::write(&newer, r#"{"version":2}"#).expect("written");
        runs.delete_all().expect("deleted");
        assert_eq!(files(&dir), [file_name(&newer)]);
    }

    #[test]
    fn delete_all_removes_every_run() {
        let (dir, mut runs) = store();
        runs.save(&run(1, 0, 2)).expect("saved");
        runs.save(&run(2, 60, 2)).expect("saved");
        runs.save(&run(3, 120, 2)).expect("saved");
        runs.delete(RunId::from_u128(3)).expect("deleted");
        fs::write(dir.join("old.json.corrupt"), "x").expect("written");
        runs.delete_all().expect("deleted");
        assert_eq!(files(&dir), ["old.json.corrupt"]);
        assert!(runs.is_empty());
        assert!(Runs::new(Some(dir)).load_index().0.is_empty());
    }

    #[test]
    fn leftovers_of_a_killed_session_are_removed_and_not_loaded() {
        let (dir, mut runs) = store();
        runs.save(&run(1, 0, 2)).expect("saved");
        fs::write(
            dir.join("run-20261209-080000.json.tmp"),
            "{\"version\":1,\"id\"",
        )
        .expect("written");
        fs::write(
            dir.join("run-20261209-090000.json.deleted"),
            to_text(&run(5, 0, 1)).expect("text"),
        )
        .expect("written");
        let (list, report) = Runs::new(Some(dir.clone())).load_index();
        assert_eq!(list.len(), 1);
        assert!(report.problems.is_empty());
        assert_eq!(files(&dir), ["run-20261209-073015.json"]);
    }

    #[test]
    fn a_run_without_samples_or_heart_rate_round_trips() {
        let (dir, mut runs) = store();
        let mut empty = run(1, 0, 0);
        empty.info.avg_hr = None;
        empty.info.max_hr = None;
        empty.info.kcal = None;
        empty.info.ascent_m = None;
        empty.info.max_incline = None;
        empty.info.laps.clear();
        empty.info.moving_time = Duration::ZERO;
        let text = to_text(&empty).expect("text");
        for key in [
            "avg-hr-bpm",
            "max-hr-bpm",
            "energy-kcal",
            "ascent-m",
            "max-incline",
        ] {
            assert!(!text.contains(key), "{key} in {text}");
        }
        assert!(text.contains("\"series\":[]"), "{text}");
        assert!(
            text.contains("\"avg-speed-centi-kmh\":0"),
            "no moving time: {text}"
        );
        runs.save(&empty).expect("saved");
        let mut again = Runs::new(Some(dir));
        assert_eq!(again.load_index().0, std::slice::from_ref(&empty.info));
        assert_eq!(again.load_series(empty.info.id), Some(Vec::new()));
    }

    #[test]
    fn heart_rate_gaps_and_zero_stay_as_they_were() {
        let (dir, mut runs) = store();
        let mut gaps = run(1, 0, 3);
        gaps.samples = vec![sample(1, None), sample(2, Some(0)), sample(3, Some(255))];
        runs.save(&gaps).expect("saved");
        let mut again = Runs::new(Some(dir));
        let _ = again.load_index();
        assert_eq!(again.load_series(gaps.info.id), Some(gaps.samples));
    }

    #[test]
    fn a_whole_day_at_one_hertz_round_trips() {
        let (dir, mut runs) = store();
        let long = run(1, 0, 86_400);
        runs.save(&long).expect("saved");
        let size = fs::metadata(dir.join("run-20261209-073015.json"))
            .expect("file")
            .len();
        assert!(size < 4_000_000, "{size} bytes");
        let mut again = Runs::new(Some(dir));
        assert_eq!(again.load_index().0, std::slice::from_ref(&long.info));
        assert_eq!(again.load_series(long.info.id), Some(long.samples));
    }

    #[test]
    fn values_at_their_limits_round_trip() {
        let (dir, mut runs) = store();
        let mut max = run(u128::MAX, 0, 1);
        max.info.start = UnixMillis(0);
        max.info.end = UnixMillis(u64::MAX);
        max.info.distance = Distance::from_metres(u32::MAX);
        max.info.max_speed = Speed::from_centi_kmh(u16::MAX);
        max.info.max_incline = Some(Incline::from_deci_percent(i16::MIN));
        max.info.kcal = Some(u32::MAX);
        max.info.avg_hr = Some(u16::MAX);
        max.info.max_hr = Some(u16::MAX);
        max.samples = vec![Sample {
            time: Duration::from_millis(u64::MAX),
            speed: Speed::from_centi_kmh(u16::MAX),
            incline: Some(Incline::from_deci_percent(i16::MAX)),
            distance: Distance::from_metres(u32::MAX),
            heart_rate: Some(u16::MAX),
        }];
        runs.save(&max).expect("saved");
        assert_eq!(files(&dir), ["run-19700101-000000.json"]);
        let mut again = Runs::new(Some(dir));
        assert_eq!(again.load_index().0, std::slice::from_ref(&max.info));
        assert_eq!(again.load_series(max.info.id), Some(max.samples));
    }

    #[test]
    fn samples_out_of_order_in_a_file_are_sorted() {
        let mut shuffled = run(1, 0, 3);
        shuffled.samples.reverse();
        let text = to_text(&shuffled).expect("text");
        let Ok(Ok(loaded)) = from_text(&text) else {
            panic!("readable");
        };
        assert!(loaded.samples.windows(2).all(|w| w[0].time <= w[1].time));
    }

    #[test]
    fn file_names_follow_the_start_in_local_time() {
        let utc = Some(UtcOffset::UTC);
        assert_eq!(base_name(UnixMillis(0), utc), "run-19700101-000000");
        assert_eq!(base_name(UnixMillis(START), utc), "run-20261209-073015");
        assert_eq!(
            base_name(UnixMillis(START + 999), utc),
            "run-20261209-073015"
        );
        assert!(base_name(UnixMillis(u64::MAX), utc).starts_with("run-"));
        assert_eq!(
            base_name(UnixMillis(START), UtcOffset::from_seconds(-8 * 3600)),
            "run-20261208-233015"
        );
        // Unknown: UTC, marked.
        assert_eq!(base_name(UnixMillis(START), None), "run-20261209-073015Z");
    }

    #[test]
    fn a_run_is_named_in_its_local_time_and_keeps_its_offset() {
        let (dir, mut runs) = store();
        let mut late = run(1, 0, 2);
        late.info.utc_offset = UtcOffset::from_seconds(16 * 3600 + 30 * 60);
        runs.save(&late).expect("saved");
        let mut unknown = run(2, 60, 2);
        unknown.info.utc_offset = None;
        runs.save(&unknown).expect("saved");
        assert_eq!(
            files(&dir),
            ["run-20261209-073115Z.json", "run-20261210-000015.json"]
        );
        let text = fs::read_to_string(dir.join("run-20261210-000015.json")).expect("read");
        assert!(text.contains("\"start-ms\":1796801415000,\"utc-offset-s\":59400,"));
        let (list, _) = Runs::new(Some(dir)).load_index();
        assert_eq!(list.len(), 2);
        let offset = |n: u128| {
            list.iter()
                .find(|r| r.id.as_u128() == n)
                .map(|r| r.utc_offset)
        };
        assert_eq!(offset(1), Some(late.info.utc_offset));
        assert_eq!(offset(2), Some(None));
    }

    #[test]
    fn files_named_in_utc_before_and_without_an_offset_load_and_keep_their_names() {
        let (dir, mut runs) = store();
        fs::create_dir_all(&dir).expect("made");
        let mut old = run(1, 0, 2);
        old.info.utc_offset = None;
        let text = to_text(&old).expect("text");
        assert!(!text.contains("utc-offset-s"));
        // As written before names were local: UTC, no `Z`.
        fs::write(dir.join("run-20261209-073015.json"), &text).expect("written");
        // An offset beyond what any zone has is ignored, not a damaged file.
        let mut odd = run(2, 60, 2);
        odd.info.utc_offset = Some(UtcOffset::UTC);
        let odd_text = to_text(&odd)
            .expect("text")
            .replace("\"utc-offset-s\":0", "\"utc-offset-s\":99999");
        fs::write(dir.join("run-20261209-073115.json"), &odd_text).expect("written");
        let (list, report) = runs.load_index();
        assert!(report.problems.is_empty());
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|r| r.utc_offset.is_none()));
        assert_eq!(
            files(&dir),
            ["run-20261209-073015.json", "run-20261209-073115.json"]
        );
        assert_eq!(runs.load_run(RunId::from_u128(1)), Some(old));
    }

    /// Not a check: prints how long the list takes for [`MAX_RUNS`] runs of 2 h at 1 Hz.
    /// `cargo test -p fennecpace --release -- --ignored --nocapture index_timing`
    #[test]
    #[ignore = "timing, run by hand"]
    fn index_timing() {
        let (dir, mut runs) = store();
        let text = to_text(&run(0, 0, 7200)).expect("text");
        fs::create_dir_all(&dir).expect("made");
        for n in 0..MAX_RUNS {
            let one = text.replacen(
                "\"id\":\"00000000000000000000000000000000\"",
                &format!("\"id\":\"{n:032x}\""),
                1,
            );
            fs::write(dir.join(format!("run-{n:04}.json")), one).expect("written");
        }
        let started = std::time::Instant::now();
        let (list, _) = runs.load_index();
        let index = started.elapsed();
        let started = std::time::Instant::now();
        let series = runs.load_series(RunId::from_u128(7)).expect("loaded");
        println!(
            "{} runs, {} bytes each: list {index:?}, one series ({} samples) {:?}",
            list.len(),
            text.len(),
            series.len(),
            started.elapsed()
        );
    }
}
