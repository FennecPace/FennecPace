//! Workout files for the driver: build the file of an export (the driver saves it through the
//! exporter like every export, so the desktop asks where), have a file picked
//! ([`pick_user_file`]) and read it.

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use fennecpace_core::session::UnixMillis;
use fennecpace_core::workout::model::Workout;

use crate::backup::pick::{ImportPicker, Picked};
use crate::local_time::Zone;
use crate::model::workout_share::{FileAnswer, FileChoices, FoundFile};
use crate::workout_file;

/// What a pick of a file to open led to.
pub enum UserPick {
    /// The desktop: the files for the app's own chooser.
    Choices(FileChoices),
    /// Answered later through the callback (Android's picker).
    Later,
    /// There is no place to pick from.
    Nothing,
}

/// Lets the user pick a workout file to open: the app's one seam for it. A platform with a
/// picker of its own opens it (the desktop's file dialog, Android's picker) and answers
/// through `done`; one without lists the workout files in the folders exports go to, for the
/// app's own chooser.
pub fn pick_user_file(
    picker: Option<&Arc<dyn ImportPicker>>,
    zone: &dyn Zone,
    done: Box<dyn FnOnce(Picked) + Send>,
) -> UserPick {
    match picker {
        Some(picker) if let Some(listing) = picker.list() => {
            UserPick::Choices(choices(&listing, zone))
        }
        Some(picker) => {
            picker.pick_workouts(done);
            UserPick::Later
        }
        None => UserPick::Nothing,
    }
}

/// The app's own chooser in place of a picker that could not be opened, if this platform has
/// one: the workout files in the folders exports go to.
pub fn fallback_choices(
    picker: Option<&Arc<dyn ImportPicker>>,
    zone: &dyn Zone,
) -> Option<FileChoices> {
    let listing = picker?.fallback()?;
    Some(choices(&listing, zone))
}

/// The workout files of the listing's folders, for the app's own chooser.
fn choices(listing: &crate::backup::pick::Listing, zone: &dyn Zone) -> FileChoices {
    let found = workout_file::list_files(&listing.folders);
    FileChoices {
        files: found
            .into_iter()
            .map(|found| {
                let modified = found
                    .modified
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| UnixMillis(u64::try_from(d.as_millis()).unwrap_or(u64::MAX)));
                FoundFile {
                    name: found
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    path: found.path,
                    utc_offset: modified.and_then(|at| zone.offset_at(at)),
                    modified,
                    bytes: found.bytes,
                }
            })
            .collect(),
        folders: listing
            .folders
            .iter()
            .map(|f| f.display().to_string())
            .collect(),
    }
}

/// The workout file of `workouts`, before it is handed to the exporter: its name and bytes.
///
/// # Errors
///
/// No workout was given, or one cannot be written; in plain words.
pub fn file(
    workouts: &[Workout],
    zone: &dyn Zone,
    now: UnixMillis,
) -> Result<(String, Vec<u8>), String> {
    let refs: Vec<&Workout> = workouts.iter().collect();
    let bytes = workout_file::export(&refs)?;
    Ok((workout_file::file_name(now, zone.offset_at(now)), bytes))
}

/// Reads and checks what was picked. A copy made for the pick is removed, read or not.
#[must_use]
pub fn open(picked: Picked) -> FileAnswer {
    let file = match picked {
        Picked::Cancelled => return FileAnswer::Cancelled,
        Picked::Failed(why) | Picked::Unavailable(why) => return FileAnswer::Read(Err(why)),
        Picked::File(file) => file,
    };
    let result = workout_file::read(&file.path);
    if file.copy {
        let _ = std::fs::remove_file(&file.path);
    }
    FileAnswer::Read(
        result
            .map(|content| (file.name.clone(), content))
            .map_err(|why| format!("{} cannot be imported: {why}", file.name)),
    )
}
