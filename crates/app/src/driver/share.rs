//! Workout files for the driver: build the file of an export (the driver saves it through the
//! exporter like every export, so the desktop asks where), have a file picked
//! ([`pick_user_file`]) and read it.

use std::sync::Arc;

use fennecpace_core::session::UnixMillis;
use fennecpace_core::workout::model::Workout;

use super::file_choices;
use crate::backup::pick::{ImportPicker, Picked};
use crate::local_time::Zone;
use crate::model::found_files::FileChoices;
use crate::model::workout_share::FileAnswer;
use crate::{gpx, workout_file, zwo};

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
            let found = workout_file::list_files(&listing.folders);
            UserPick::Choices(file_choices(found, &listing.folders, zone))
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
    let found = workout_file::list_files(&listing.folders);
    Some(file_choices(found, &listing.folders, zone))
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
    let read = picked.read(|file| {
        let name = file.name.clone();
        if zwo::is_zwo_file_name(&name) {
            zwo::read(&file.path).map(|content| FileAnswer::Zwo(name, content))
        } else if gpx::is_gpx_file_name(&name) {
            gpx::read(&file.path, &name).map(|content| FileAnswer::Read(Ok((name, content))))
        } else {
            workout_file::read(&file.path).map(|content| FileAnswer::Read(Ok((name, content))))
        }
    });
    match read {
        None => FileAnswer::Cancelled,
        Some(Ok(answer)) => answer,
        Some(Err(why)) => FileAnswer::Read(Err(why)),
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
    use crate::backup::pick::PickedFile;

    #[test]
    fn a_zwo_file_is_read_as_one_whatever_the_case_of_its_name() {
        let dir = tempfile_dir();
        let path = dir.join("copy");
        let text = "<workout_file><name>Race</name><sportType>run</sportType>\
            <durationType>time</durationType><workout>\
            <SteadyState Duration=\"600\" Power=\"1.0\" pace=\"2\"/></workout></workout_file>";
        std::fs::write(&path, text).expect("written");
        let answer = open(Picked::File(PickedFile {
            path: path.clone(),
            name: "Race.ZWO".to_owned(),
            copy: true,
        }));
        let FileAnswer::Zwo(name, file) = answer else {
            panic!("read as a .zwo file: {answer:?}");
        };
        assert_eq!((name.as_str(), file.name.as_str()), ("Race.ZWO", "Race"));
        assert!(!path.exists(), "the copy is let go");

        std::fs::write(&path, "no xml").expect("written");
        let answer = open(Picked::File(PickedFile {
            path,
            name: "bad.zwo".to_owned(),
            copy: true,
        }));
        let FileAnswer::Read(Err(why)) = answer else {
            panic!("refused: {answer:?}");
        };
        assert!(why.starts_with("bad.zwo cannot be imported: "), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("fennecpace-zwo-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }
}
