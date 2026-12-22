//! Workout files in the workout library (feature `workout-sharing`): export one workout or a
//! chosen set, and import the workouts of a file someone sent (the file and its rules are in
//! [`crate::workout_file`]). This module holds where an export or import stands; the files are
//! written and read by the driver.
//!
//! # Export
//!
//! One workout from the editor ("Export"), or several: "Export workouts" turns the list into a
//! selection (a tap ticks a workout instead of opening it), "Export 3" writes the file. A
//! built-in template can be exported too: the file holds a copy of it as a normal workout under
//! the template's name. The workout is written as the editor shows it.
//!
//! # Import
//!
//! "Import workouts": the platform picks the file (the desktop: the app's own chooser of the
//! `*.fpworkouts` files in the folders exports go to; Android: the system's picker), the driver
//! reads and checks it, and a sheet lists its workouts. Nothing is stored before the user
//! confirms, and an import only ever adds workouts: no saved workout is changed, renamed or
//! replaced.
//!
//! Each row: the name (editable), length, top speed and top incline, and a tick (all ticked at
//! first). Names:
//!
//! - Two names are the same when they are equal after trimming, ignoring case
//!   ([`name_key`]).
//! - A name that is taken (by a saved workout, or by a row above it in the file) is proposed
//!   with ` #2` behind it, or the next free number; a name that already ends in ` #n` counts on
//!   from `n` (`Hills #2` becomes `Hills #3`, never `Hills #2 #2`). When the suffix would pass
//!   the name's length bound the base is shortened, never the suffix ([`free_name`]). The row
//!   then says "Name was taken".
//! - A ticked row whose name is empty, too long or taken (by a saved workout or by a ticked
//!   row above it) says why, and the import cannot be confirmed.
//!
//! A workout the user already has (same name and the same steps) is still offered, unticked,
//! with "You already have this workout". A workout the file's checks refuse is listed with the
//! reason and cannot be ticked; the others can still be imported.
//!
//! Speeds and inclines are not limited by an import: a workout is stored exactly as written.
//! At run time the belt controller holds every target at the lower of the machine's maximum
//! and the user's limit. The row says so when the workout goes above the user's limit or the
//! known machine's range; that note is information and blocks nothing.
//!
//! Pace zones: a step that asks for a built-in zone ("Tempo") is imported as that zone and
//! runs at the receiver's own range for it; a step that asked for a zone the sender made is
//! imported as a fixed speed with the sender's value, because that zone does not exist here.
//! The row says which of the two happened ([`zone_note`]).
//!
//! An import is refused while a run is open; it never starts a workout and never connects to
//! anything.
//!
//! # Workouts from codes
//!
//! A set of codes of the device transfer that holds workouts alone ("Workouts only", see
//! [`crate::transfer`]) opens this same sheet ([`WorkoutShare::offer_received`]): its
//! workouts are checked as a file's and go through the same names, duplicates and pace zones
//! as above. The sheet says that only workouts are added and nothing else changes.
//!
//! # `.zwo` files
//!
//! With the setting "Zwift workouts" on, an export first asks which kind of file
//! ([`Stage::Format`]; the History opens the same sheet for the plan of a run), and a picked `.zwo` file opens the import sheet with the runner's 10 km
//! pace above its one row; see [`zwo`].
//!
//! # A file from outside
//!
//! "Open with" or "Share" on a workout file in another app ([`crate::open_with`]) leads to
//! the same sheet: the file is read and checked by the same code, and nothing is stored
//! before the user confirms. It only starts the import when "Import workouts" could start
//! one: the flag on, no run open, nothing else under way here; otherwise a notice says why
//! and the file is let go. Its name has to end in `.fpworkouts`; that is the only use of the
//! name besides showing it.

use std::collections::HashSet;
use std::path::PathBuf;

use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::model::{Block, Target, Workout};
use fennecpace_core::workout::plan::Plan;
use fennecpace_core::workout::target::TodayOffset;

use fennecpace_core::session::UnixMillis;

use super::fields::{self, MAX_NAME_CHARS};
use super::local_time::{self, UtcOffset};
use super::pace_zones::PaceZones;
use super::types::Units;
use super::view::{ImportFileRow, ShareRow, WorkoutShareView, int, secs};
use super::workouts::{self, PREVIEW_INCREMENT};
use crate::workout_file::{Incoming, WorkoutFile, ZoneUse, foreign_zones_fixed};
use crate::zwo::Zwo;

use self::zwo::{FormatSheet, PaceEdit, ZwiftPace, ZwoReview};

/// A workout file found for the desktop's chooser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFile {
    /// Where it is.
    pub path: PathBuf,
    /// Its file name, as shown.
    pub name: String,
    /// When it was last written, if the system tells.
    pub modified: Option<UnixMillis>,
    /// The offset of local time at `modified`, for its date.
    pub utc_offset: Option<UtcOffset>,
    /// Its size.
    pub bytes: u64,
}

/// What the desktop's chooser offers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileChoices {
    /// The files, in any order (shown newest first).
    pub files: Vec<FoundFile>,
    /// The folders looked in, as shown.
    pub folders: Vec<String>,
}

/// What the user does with workout files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareIntent {
    /// "Export workouts": the list becomes a selection.
    StartSelecting,
    /// Leave the selection without exporting.
    CancelSelecting,
    /// Tick or untick the list entry at this index (in the selection).
    Toggle(i32),
    /// "Export n": write the ticked workouts into one file.
    ExportSelected,
    /// Export the list entry at this index alone (the editor's "Export").
    ExportOne(i32),
    /// The plan of the run selected in the History as a `.zwo` file.
    ExportRunZwo,
    /// "Import workouts": find the file.
    Import,
    /// The desktop's chooser: read the file at this index of the list as shown.
    Choose(i32),
    /// The desktop's chooser: closed without choosing.
    CancelChoice,
    /// The import sheet: tick or untick a row.
    SetTicked(i32, bool),
    /// The import sheet: the name of a row as typed (every keystroke).
    Rename(i32, String),
    /// The import sheet: "Import n workouts".
    Confirm,
    /// The import sheet: closed without importing.
    Cancel,
    /// The export sheet: a `.zwo` file (true) or the app's own.
    SetZwo(bool),
    /// The export or import sheet: the Zwift pace.
    ZwiftPace(PaceEdit),
    /// The export sheet: "Export".
    ExportFormat,
    /// The export sheet: closed without exporting.
    CancelFormat,
    /// A file handed to the app from outside ("Open with", "Share"; see
    /// [`crate::open_with`]): offered as if it had been picked with "Import workouts", when
    /// that may happen now.
    Opened(crate::backup::pick::Picked),
}

/// The driver's answers about workout files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAnswer {
    /// The export finished: where the file went, or why not.
    Exported(Result<String, String>),
    /// A file was read: its name as shown and what it holds, or why it cannot be imported.
    Read(Result<(String, WorkoutFile), String>),
    /// A `.zwo` file was read: its name as shown and what it holds.
    Zwo(String, Zwo),
    /// The picker was closed without a choice.
    Cancelled,
    /// The desktop: the workout files found, for the app's own chooser.
    Choices(FileChoices),
}

/// One workout of the file being imported.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    /// Its name in the file.
    original: String,
    /// Its steps, or why it cannot be imported.
    blocks: Result<Vec<Block>, String>,
    /// The name proposed: the original, or a free one if that is taken.
    proposed: String,
    /// The name as typed.
    name: String,
    ticked: bool,
    /// The user has this workout already (same name and steps).
    duplicate: bool,
    /// How its steps use pace zones.
    zones: ZoneUse,
}

impl Row {
    const fn importable(&self) -> bool {
        self.blocks.is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Idle,
    /// The list is a selection; the keys of the ticked entries.
    Selecting(Vec<String>),
    /// The export sheet: which kind of file (only with `.zwo` files switched on).
    Format(Box<FormatSheet>),
    /// The driver writes the file.
    Exporting,
    /// The platform picks the file, or the driver reads it.
    Finding,
    /// The desktop's chooser is open.
    Choose(FileChoices),
    /// The import sheet; `codes`: the workouts came from a set of codes (device transfer)
    /// rather than a file. `zwo`: the file is a `.zwo` file.
    Review {
        file: String,
        rows: Vec<Row>,
        codes: bool,
        zwo: Option<Box<ZwoReview>>,
    },
}

/// Shown when an import is asked for while a run is open.
pub const REFUSED: &str = "Workouts cannot be imported while a run is open.";

/// Shown when a file from outside arrives while another import or export is under way.
pub const BUSY: &str = "Finish or close the workout export or import that is open, then \
                        open this file again.";

/// Shown when a file from outside arrives while workout files are switched off.
pub const SWITCHED_OFF: &str = "Workout files are switched off in Settings.";

/// Why a file from outside whose name is not a workout file's is not read.
pub const NOT_A_WORKOUT_FILE: &str = "this is not a FennecPace workout file (its name does \
                                      not end in .fpworkouts)";

/// Shown under a row whose name is empty.
pub const NAME_EMPTY: &str = "A workout needs a name.";

/// Shown under a row whose name is taken by a saved workout.
pub const NAME_TAKEN: &str = "This name is taken.";

/// Shown under a row whose name is taken by a ticked row above it.
pub const NAME_TWICE: &str = "Used twice in this list.";

/// Shown under a row whose name was changed by the proposal.
pub const NAME_WAS_TAKEN: &str = "Name was taken";

/// Where workouts received in codes come from, as the import sheet names it.
pub const FROM_CODES: &str = "the codes you scanned";

/// Shown under a workout the user already has.
pub const ALREADY: &str = "You already have this workout.";

/// What the app knows about the machine's range for the notes: the connected machine's, else
/// the last one connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MachineRange {
    /// Highest speed, 0.01 km/h.
    pub speed_max: Option<u16>,
    /// Highest incline, 0.1 %.
    pub incline_max: Option<i16>,
}

/// What the rows are compared with.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// The saved workouts.
    pub saved: &'a [Workout],
    /// The user's limits.
    pub caps: UserCaps,
    /// The machine, if its range is known.
    pub machine: MachineRange,
    /// Display units.
    pub units: Units,
}

/// The key two names are compared by: trimmed, ignoring case.
#[must_use]
pub fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// `name` split into its base and the number of a trailing ` #n` (n ≥ 1), if any.
fn split_number(name: &str) -> (&str, Option<u32>) {
    if let Some((base, digits)) = name.rsplit_once(" #")
        && !base.trim().is_empty()
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = digits.parse::<u32>()
        && n >= 1
    {
        return (base, Some(n));
    }
    (name, None)
}

/// `name` (trimmed) if `taken` says it is free, else the base with ` #n` behind it for the
/// first free `n` from 2 (or from one past the number the name already ends in). The base is
/// cut so that the whole stays within [`MAX_NAME_CHARS`]. An empty name stays empty.
#[must_use]
pub fn free_name(name: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let name = name.trim();
    if name.is_empty() || !taken(name) {
        return name.to_owned();
    }
    let (base, number) = split_number(name);
    let first = number.map_or(2, |n| n.saturating_add(1)).max(2);
    (first..=u32::MAX)
        .map(|n| {
            let suffix = format!(" #{n}");
            let room = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
            format!("{}{suffix}", fields::cut(base, room).trim_end())
        })
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| name.to_owned())
}

/// The rows of a file: proposals made against the saved workouts and the rows above.
///
/// Pace zones are settled here, before anything is compared or shown: a step in a built-in
/// zone takes the speed of the receiver's zone of that key, a step in a zone of the sender's
/// own becomes a fixed speed with the sender's value.
fn rows(file: WorkoutFile, saved: &[Workout], zones: &PaceZones) -> Vec<Row> {
    let mut taken: HashSet<String> = saved.iter().map(|w| name_key(&w.name)).collect();
    file.workouts
        .into_iter()
        .map(|Incoming { name, mut blocks }| {
            let zone_use = blocks.as_mut().map_or_else(
                |_| ZoneUse::default(),
                |blocks| {
                    let zone_use = foreign_zones_fixed(blocks);
                    own_zone_speeds(blocks, zones);
                    zone_use
                },
            );
            let duplicate = blocks.as_ref().is_ok_and(|b| {
                saved
                    .iter()
                    .any(|w| name_key(&w.name) == name_key(&name) && &w.blocks == b)
            });
            let proposed = if blocks.is_ok() {
                let proposed = free_name(&name, &|n| taken.contains(&name_key(n)));
                taken.insert(name_key(&proposed));
                proposed
            } else {
                name.clone()
            };
            Row {
                ticked: blocks.is_ok() && !duplicate,
                original: name,
                name: proposed.clone(),
                proposed,
                blocks,
                duplicate,
                zones: zone_use,
            }
        })
        .collect()
}

/// Gives every step in a built-in zone the speed of the receiver's zone.
fn own_zone_speeds(blocks: &mut [Block], zones: &PaceZones) {
    for block in blocks {
        for step in block.steps_mut() {
            if let Target::Zone { zone, speed } = &mut step.target
                && let Some(own) = zones.speed_of(*zone)
            {
                *speed = own;
            }
        }
    }
}

/// What a row says about the pace zones of its workout; `None` for a workout without zones.
#[must_use]
pub const fn zone_note(zones: ZoneUse) -> Option<&'static str> {
    match (zones.builtin > 0, zones.foreign > 0) {
        (true, false) => Some(ZONES_OWN),
        (false, true) => Some(ZONES_FIXED),
        (true, true) => Some(ZONES_BOTH),
        (false, false) => None,
    }
}

/// The workout's zone steps run at the receiver's zones.
pub const ZONES_OWN: &str = "Uses pace zones: it runs at your own zones.";
/// The workout's zone steps asked for zones only the sender has.
pub const ZONES_FIXED: &str =
    "Used pace zones of the sender's own: imported at the sender's speeds.";
/// Both kinds in one workout.
pub const ZONES_BOTH: &str = "Uses pace zones: the built-in ones run at your own zones, the sender's own are imported at the sender's speeds.";

/// Why the name of row `index` cannot be imported, if it cannot.
fn name_problem(rows: &[Row], index: usize, saved: &[Workout]) -> Option<&'static str> {
    let row = rows.get(index)?;
    if !row.ticked || !row.importable() {
        return None;
    }
    let name = row.name.trim();
    if name.is_empty() {
        return Some(NAME_EMPTY);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Some("At most 60 characters.");
    }
    let key = name_key(name);
    if saved.iter().any(|w| name_key(&w.name) == key) {
        return Some(NAME_TAKEN);
    }
    if rows
        .iter()
        .take(index)
        .any(|r| r.ticked && r.importable() && name_key(&r.name) == key)
    {
        return Some(NAME_TWICE);
    }
    None
}

/// The note on a row's speed and incline, if the workout goes above the user's limit or the
/// machine's range. Information only: the workout is imported as written either way.
///
/// The workout can be started either way: the belt controller holds a step at the user's own
/// limit, or at the machine's maximum where that is the lower one, and the note says which.
fn limit_note(peak_speed: u16, peak_incline: i16, ctx: &Context<'_>) -> String {
    let mut notes = Vec::new();
    let cap_speed = ctx.caps.max_speed().centi_kmh();
    if peak_speed > cap_speed {
        notes.push(format!(
            "Goes up to {}. Your limit is {}: the belt stops rising there.",
            fields::speed_label(Speed::from_centi_kmh(peak_speed), ctx.units),
            fields::speed_label(Speed::from_centi_kmh(cap_speed), ctx.units),
        ));
    } else if let Some(max) = ctx.machine.speed_max.filter(|&max| peak_speed > max) {
        notes.push(format!(
            "Goes up to {}. Your treadmill goes up to {}: the belt stops rising there.",
            fields::speed_label(Speed::from_centi_kmh(peak_speed), ctx.units),
            fields::speed_label(Speed::from_centi_kmh(max), ctx.units),
        ));
    }
    let cap_incline = ctx.caps.max_incline().deci_percent();
    if peak_incline > cap_incline {
        notes.push(format!(
            "Climbs to {}. Your limit is {}: the incline stops rising there.",
            fields::incline_label(Incline::from_deci_percent(peak_incline)),
            fields::incline_label(Incline::from_deci_percent(cap_incline)),
        ));
    } else if let Some(max) = ctx.machine.incline_max.filter(|&max| peak_incline > max) {
        notes.push(format!(
            "Climbs to {}. Your treadmill goes up to {}: the incline stops rising there.",
            fields::incline_label(Incline::from_deci_percent(peak_incline)),
            fields::incline_label(Incline::from_deci_percent(max)),
        ));
    }
    notes.join(" ")
}

/// Workout files of the library. See the [module documentation](self).
#[derive(Debug, Clone, Default)]
pub struct WorkoutShare {
    stage: Stage,
}

impl WorkoutShare {
    /// Whether nothing is under way.
    #[must_use]
    pub fn idle(&self) -> bool {
        self.stage == Stage::Idle
    }

    /// Whether the list is a selection.
    #[must_use]
    pub const fn selecting(&self) -> bool {
        matches!(self.stage, Stage::Selecting(_))
    }

    /// Whether the import sheet is open.
    #[must_use]
    pub const fn reviewing(&self) -> bool {
        matches!(self.stage, Stage::Review { .. })
    }

    /// "Export workouts": an empty selection. Only from idle.
    pub fn start_selecting(&mut self) {
        if self.idle() {
            self.stage = Stage::Selecting(Vec::new());
        }
    }

    /// Back to idle from the selection, the chooser or the sheet; nothing is written.
    pub fn cancel(&mut self) {
        if matches!(
            self.stage,
            Stage::Selecting(_) | Stage::Choose(_) | Stage::Review { .. }
        ) {
            self.stage = Stage::Idle;
        }
    }

    /// Ticks or unticks the entry with `key`.
    pub fn toggle(&mut self, key: &str) {
        if let Stage::Selecting(keys) = &mut self.stage {
            if let Some(at) = keys.iter().position(|k| k == key) {
                keys.remove(at);
            } else {
                keys.push(key.to_owned());
            }
        }
    }

    /// The ticked keys (empty outside the selection).
    #[must_use]
    pub fn ticked(&self) -> &[String] {
        match &self.stage {
            Stage::Selecting(keys) => keys,
            _ => &[],
        }
    }

    /// An export goes to the driver.
    pub fn export_started(&mut self) {
        self.stage = Stage::Exporting;
    }

    /// The search for a file starts.
    pub fn finding(&mut self) {
        self.stage = Stage::Finding;
    }

    /// The driver answered. Returns what to tell the user: a title and text, `Ok` for news,
    /// `Err` for a failure; `None`: nothing to say.
    pub fn answer(
        &mut self,
        answer: FileAnswer,
        saved: &[Workout],
        zones: &PaceZones,
    ) -> Option<Result<(String, String), (String, String)>> {
        match answer {
            FileAnswer::Exported(result) => {
                if self.stage != Stage::Exporting {
                    return None;
                }
                self.stage = Stage::Idle;
                Some(match result {
                    Ok(text) => Ok(("Workouts exported".to_owned(), text)),
                    Err(why) => Err(("Workouts not exported".to_owned(), why)),
                })
            }
            FileAnswer::Read(result) => {
                if self.stage != Stage::Finding {
                    return None;
                }
                match result {
                    Ok((file, content)) => {
                        self.stage = Stage::Review {
                            file,
                            rows: rows(content, saved, zones),
                            codes: false,
                            zwo: None,
                        };
                        None
                    }
                    Err(why) => {
                        self.stage = Stage::Idle;
                        Some(Err(("Workouts not imported".to_owned(), why)))
                    }
                }
            }
            // Needs the runner's pace: `offer_zwo`.
            FileAnswer::Zwo(..) => None,
            FileAnswer::Cancelled => {
                // The picker was closed, or the "Save as" dialog of an export.
                if matches!(self.stage, Stage::Finding | Stage::Exporting) {
                    self.stage = Stage::Idle;
                }
                None
            }
            FileAnswer::Choices(mut choices) => {
                if self.stage != Stage::Finding {
                    return None;
                }
                choices.files.sort_by(|a, b| {
                    b.modified
                        .cmp(&a.modified)
                        .then_with(|| a.name.cmp(&b.name))
                });
                self.stage = Stage::Choose(choices);
                None
            }
        }
    }

    /// Workouts received in a set of codes (device transfer): the import sheet opens with
    /// them, as for a file, under the same rules. Only from idle: whether it opened.
    pub fn offer_received(
        &mut self,
        file: WorkoutFile,
        saved: &[Workout],
        zones: &PaceZones,
    ) -> bool {
        if !self.idle() {
            return false;
        }
        self.stage = Stage::Review {
            file: FROM_CODES.to_owned(),
            rows: rows(file, saved, zones),
            codes: true,
            zwo: None,
        };
        true
    }

    /// A `.zwo` file was read: the import sheet opens with it. Only while one is looked for.
    pub fn offer_zwo(
        &mut self,
        name: String,
        file: Zwo,
        zwift_pace: ZwiftPace,
        saved: &[Workout],
        zones: &PaceZones,
    ) {
        if self.stage != Stage::Finding {
            return;
        }
        let review = ZwoReview { file, zwift_pace };
        self.stage = Stage::Review {
            file: name,
            rows: rows(review.workouts(), saved, zones),
            codes: false,
            zwo: Some(Box::new(review)),
        };
    }

    /// The export sheet opens. Only from idle or the selection.
    pub fn ask_format(&mut self, sheet: FormatSheet) {
        if self.idle() || self.selecting() {
            self.stage = Stage::Format(Box::new(sheet));
        }
    }

    /// The export sheet: the kind of file. One that cannot hold the choice is not taken.
    pub fn set_zwo(&mut self, on: bool) {
        if let Stage::Format(sheet) = &mut self.stage {
            sheet.zwo = sheet.only_zwo || (on && sheet.can_zwo());
        }
    }

    /// The export sheet: closed, back to the selection it came from.
    pub fn cancel_format(&mut self) {
        if let Stage::Format(sheet) = &mut self.stage {
            self.stage = sheet.back.take().map_or(Stage::Idle, Stage::Selecting);
        }
    }

    /// "Export" in the export sheet: the sheet, which closes. `None`: it cannot go ahead.
    pub fn take_format(&mut self) -> Option<FormatSheet> {
        match &self.stage {
            Stage::Format(sheet) if sheet.can_export() => {}
            _ => return None,
        }
        match std::mem::replace(&mut self.stage, Stage::Exporting) {
            Stage::Format(sheet) => Some(*sheet),
            _ => None,
        }
    }

    /// The Zwift pace of the open sheet, `None` when it has none.
    #[must_use]
    pub fn zwift_pace(&self) -> Option<&ZwiftPace> {
        match &self.stage {
            Stage::Format(sheet) => Some(&sheet.zwift_pace),
            Stage::Review { zwo: Some(z), .. } => Some(&z.zwift_pace),
            _ => None,
        }
    }

    /// Changes the Zwift pace of the open sheet. In the import sheet the workout's speeds
    /// follow; its tick and a name the user typed stay.
    pub fn edit_zwift_pace(
        &mut self,
        edit: &PaceEdit,
        units: Units,
        saved: &[Workout],
        zones: &PaceZones,
    ) {
        match &mut self.stage {
            Stage::Format(sheet) => sheet.zwift_pace.edit(edit, units),
            Stage::Review {
                rows: shown,
                zwo: Some(review),
                ..
            } => {
                review.zwift_pace.edit(edit, units);
                let mut next = rows(review.workouts(), saved, zones);
                for (new, old) in next.iter_mut().zip(shown.iter()) {
                    if old.name != old.proposed {
                        new.name.clone_from(&old.name);
                    }
                    if old.importable() && new.importable() && !old.duplicate {
                        new.ticked = old.ticked;
                    }
                }
                *shown = next;
            }
            _ => {}
        }
    }

    /// The user chose the file at `index` of the chooser: where it is and its name as shown.
    pub fn choose(&mut self, index: i32) -> Option<(PathBuf, String)> {
        let Stage::Choose(choices) = &self.stage else {
            return None;
        };
        let file: &FoundFile = choices.files.get(usize::try_from(index).ok()?)?;
        let chosen = (file.path.clone(), file.path.display().to_string());
        self.stage = Stage::Finding;
        Some(chosen)
    }

    /// Ticks or unticks row `index`; a row that cannot be imported stays unticked.
    pub fn set_ticked(&mut self, index: i32, on: bool) {
        if let Stage::Review { rows, .. } = &mut self.stage
            && let Some(row) = usize::try_from(index).ok().and_then(|i| rows.get_mut(i))
            && row.importable()
        {
            row.ticked = on;
        }
    }

    /// The name of row `index` as typed.
    pub fn rename(&mut self, index: i32, name: String) {
        if let Stage::Review { rows, .. } = &mut self.stage
            && let Some(row) = usize::try_from(index).ok().and_then(|i| rows.get_mut(i))
            && row.importable()
        {
            row.name = name;
        }
    }

    /// Whether the import can be confirmed: something ticked and no name problem.
    #[must_use]
    pub fn can_confirm(&self, saved: &[Workout]) -> bool {
        let Stage::Review { rows, .. } = &self.stage else {
            return false;
        };
        rows.iter().any(|r| r.ticked && r.importable())
            && (0..rows.len()).all(|i| name_problem(rows, i, saved).is_none())
    }

    /// "Import": the ticked workouts with their names (trimmed), in the file's order, to be
    /// added; the sheet closes. `None` (nothing changes) when [`Self::can_confirm`] is false.
    pub fn confirm(&mut self, saved: &[Workout]) -> Option<Vec<(String, Vec<Block>)>> {
        if !self.can_confirm(saved) {
            return None;
        }
        let Stage::Review { rows, .. } = std::mem::take(&mut self.stage) else {
            return None;
        };
        Some(
            rows.into_iter()
                .filter(|r| r.ticked)
                .filter_map(|r| Some((r.name.trim().to_owned(), r.blocks.ok()?)))
                .collect(),
        )
    }

    /// The view; `entries`: the keys of the library's list, in order.
    #[must_use]
    pub fn view(&self, enabled: bool, entries: &[String], ctx: &Context<'_>) -> WorkoutShareView {
        let ticked = self.ticked();
        let count = ticked.len();
        let mut view = WorkoutShareView {
            enabled,
            selecting: self.selecting(),
            ticked: entries.iter().map(|k| ticked.contains(k)).collect(),
            export_label: if count == 0 {
                "Export".to_owned()
            } else {
                format!("Export {count}")
            },
            can_export_selected: count > 0,
            busy: matches!(self.stage, Stage::Exporting | Stage::Finding),
            busy_text: match self.stage {
                Stage::Exporting => "Writing the file…".to_owned(),
                Stage::Finding => "Reading the file…".to_owned(),
                _ => String::new(),
            },
            ..WorkoutShareView::default()
        };
        if let Stage::Choose(choices) = &self.stage {
            view.choose_open = true;
            view.choose_files = choices.files.iter().map(file_row).collect();
            if choices.files.is_empty() {
                view.choose_empty = if choices.folders.is_empty() {
                    "No workout file found.".to_owned()
                } else {
                    format!(
                        "No workout file found. FennecPace looked for ….fpworkouts files in {}.",
                        choices.folders.join(" and ")
                    )
                };
            }
        }
        if let Stage::Format(sheet) = &self.stage {
            view.format_open = true;
            view.format_title = sheet.title();
            view.format_zwo = sheet.zwo;
            view.format_only_zwo = sheet.only_zwo;
            view.format_can_zwo = sheet.can_zwo();
            view.format_note = sheet.note();
            view.format_can_export = sheet.can_export();
        }
        if let Some(zwift_pace) = self.zwift_pace() {
            view.zwift_race = int(zwift_pace.race.index());
            view.zwift_pace = zwift_pace.text(ctx.units);
            zwift_pace.note().clone_into(&mut view.zwift_pace_note);
            view.zwift_pace_error = !zwift_pace.error.is_empty() || zwift_pace.pace().is_none();
        }
        if let Stage::Review {
            file,
            rows,
            codes,
            zwo,
        } = &self.stage
        {
            view.review_zwo = zwo.is_some();
            view.review_open = true;
            view.review_file.clone_from(file);
            let n = rows.iter().filter(|r| r.ticked && r.importable()).count();
            view.review_text = if *codes {
                let adds = match n {
                    0 => "Adds no workout yet".to_owned(),
                    1 => "Adds 1 workout".to_owned(),
                    n => format!("Adds {n} workouts"),
                };
                format!(
                    "From {file}. {adds} to your list; nothing else changes: your settings, \
                     pace zones and workouts stay as they are. Tick the workouts you want and \
                     check their names."
                )
            } else {
                format!(
                    "From {file}. Tick the workouts you want and check their names: an import \
                     only adds workouts, it never changes yours."
                )
            };
            view.rows = rows
                .iter()
                .enumerate()
                .map(|(i, row)| share_row(rows, i, row, ctx))
                .collect();
            view.confirm_text = match n {
                0 => "Import".to_owned(),
                1 => "Import 1 workout".to_owned(),
                n => format!("Import {n} workouts"),
            };
            view.can_confirm = self.can_confirm(ctx.saved);
        }
        view
    }
}

/// A row of the chooser: the file name, and its date in local time and size.
fn file_row(file: &FoundFile) -> ImportFileRow {
    let size = super::data::size_text(file.bytes);
    let detail = match file.modified {
        Some(at) => {
            let c = local_time::civil(at, file.utc_offset);
            format!(
                "{} {:02}:{:02} · {size}",
                local_time::date(at, file.utc_offset),
                c.hour,
                c.minute
            )
        }
        None => size,
    };
    ImportFileRow {
        name: file.name.clone(),
        detail,
    }
}

fn share_row(rows: &[Row], index: usize, row: &Row, ctx: &Context<'_>) -> ShareRow {
    let mut out = ShareRow {
        name: row.name.clone(),
        original: row.original.clone(),
        ticked: row.ticked,
        importable: row.importable(),
        ..ShareRow::default()
    };
    match &row.blocks {
        Err(why) => {
            out.note = format!("Cannot be imported: {why}.");
            out.note_warning = true;
        }
        Ok(blocks) => {
            let workout = Workout {
                id: fennecpace_core::workout::model::WorkoutId::from_u128(0),
                name: String::new(),
                blocks: blocks.clone(),
            };
            let figures =
                workouts::figures(&Plan::new(&workout), TodayOffset::NONE, PREVIEW_INCREMENT);
            out.duration_s = figures.duration.map_or(0, secs);
            out.distance_m = figures.distance_m.map_or(0, int);
            out.peak_speed = int(figures.peak_speed);
            out.peak_incline = int(figures.peak_incline);
            let mut notes = Vec::new();
            if row.duplicate {
                notes.push(ALREADY.to_owned());
            }
            if let Some(zones) = zone_note(row.zones) {
                notes.push(zones.to_owned());
            }
            let limits = limit_note(figures.peak_speed, figures.peak_incline, ctx);
            if !limits.is_empty() {
                notes.push(limits);
            }
            out.note = notes.join(" ");
        }
    }
    if let Some(problem) = name_problem(rows, index, ctx.saved) {
        out.name_note = problem.to_owned();
        out.name_error = true;
    } else if row.importable() && row.proposed != row.original.trim() && row.name == row.proposed {
        out.name_note = format!("{NAME_WAS_TAKEN}: “{}”", row.original.trim());
    }
    out
}

mod app;
pub mod zwo;

#[cfg(test)]
mod tests;
