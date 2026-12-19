//! A run as a file to hand to someone else: a coach, or another device of the user's.
//!
//! The file is the stored run as `runs/` keeps it ([`crate::persist::runs`]): totals, laps,
//! pauses, the plan the run followed and the 1 Hz series. It is named
//! `fennecpace-run-YYYYMMDD-HHMMSS.fprun` and written by the History's export like a FIT file.
//! Another FennecPace reads it with "Import run" on the History page and lists it as a run
//! of its own, marked as imported. Nothing in it reaches the belt: it is a record to look at.
//!
//! A file is read only up to [`MAX_BYTES`]. One that is not a run of this format, or is from
//! a newer version, is refused in plain words and nothing is stored.

use std::path::Path;

use fennecpace_core::session::Sample;

use crate::backup::pick::Picked;
use crate::model::history::{RunInfo, StoredRun};
use crate::persist::runs;

/// File name extension, without the dot.
pub const EXTENSION: &str = "fprun";

/// The largest file that is read. A whole day at 1 Hz is under 3 MB.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Whether `file_name` has the run file's extension.
#[must_use]
pub fn is_run_file_name(file_name: &str) -> bool {
    file_name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case(EXTENSION))
}

/// The run as the file's text. A run that was itself imported is written as a plain run.
///
/// # Errors
///
/// Serialisation failed (it does not for these types), in plain words.
pub fn to_text(info: &RunInfo, samples: &[Sample]) -> Result<String, String> {
    let mut info = info.clone();
    info.imported = false;
    runs::to_text(&StoredRun {
        info,
        samples: samples.to_vec(),
    })
    .map_err(|e| e.to_string())
}

/// The run of a file's text, marked as imported.
///
/// # Errors
///
/// The text is not a run file, or is one of a newer version; in plain words.
pub fn parse(text: &str) -> Result<StoredRun, String> {
    match runs::from_text(text) {
        Ok(Ok(mut run)) => {
            run.info.imported = true;
            Ok(run)
        }
        Ok(Err(version)) => Err(format!(
            "it was written by a newer FennecPace (run format {version}); update this app"
        )),
        Err(_) => Err("it is not a FennecPace run file".to_owned()),
    }
}

fn read_path(path: &Path) -> Result<StoredRun, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err(format!(
            "the file is too big (at most {} MB)",
            MAX_BYTES / (1024 * 1024)
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|_| "it cannot be read as text".to_owned())?;
    parse(&text)
}

/// Reads what a pick ended with. `None`: the user cancelled, nothing to show. A copy made
/// for the pick is removed.
#[must_use]
pub fn read(picked: Picked) -> Option<Result<StoredRun, String>> {
    let file = match picked {
        Picked::Cancelled => return None,
        Picked::Failed(why) => return Some(Err(why)),
        Picked::Unavailable(why) => {
            return Some(Err(format!(
                "No file dialog could be opened ({why}). Open the file with FennecPace from your \
                 file manager instead."
            )));
        }
        Picked::File(file) => file,
    };
    let result = read_path(&file.path);
    if file.copy {
        let _ = std::fs::remove_file(&file.path);
    }
    Some(result.map_err(|why| format!("{} cannot be imported: {why}.", file.name)))
}

#[cfg(test)]
mod tests;
