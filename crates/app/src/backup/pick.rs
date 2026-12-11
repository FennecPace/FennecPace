//! How the file to import is picked, per platform, and the one way a picked file is checked.
//!
//! The model only asks for a file ([`Command::FindImport`](crate::model::types::Command)) and
//! gets back what it holds or why not; it never knows how the file was picked. An
//! [`ImportPicker`] does the picking:
//!
//! - desktop: [`NewestDataFile`], the newest `fennecpace-data-*.json` in the export folders,
//!   answered at once;
//! - Android: the system's document picker (in `crates/app-android`), answered later from
//!   another thread with a copy of the chosen document in the app's cache.
//!
//! Whatever was picked goes through [`open`], which reads it with [`super::read_at_most`] and
//! checks the whole file with [`super::parse`]: the same rules and the same messages for every
//! platform. A copy made for the import is removed by [`open`] once it has been read, whatever
//! the outcome; the checked content is held in memory until the user answers.

use std::fs;
use std::path::PathBuf;

use super::{DataFile, FORMAT, MAX_IMPORT_BYTES};

/// A picked file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedFile {
    /// Where it can be read now.
    pub path: PathBuf,
    /// How it is shown to the user: the path on the desktop, the document's name on Android.
    pub name: String,
    /// It is a copy made for this import: removed once it has been read.
    pub copy: bool,
}

/// What a pick ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked {
    /// A file to check.
    File(PickedFile),
    /// The user closed the picker without choosing: nothing happens, nothing is shown.
    Cancelled,
    /// No file could be had, in plain words (none found, unreadable, too big).
    Failed(String),
}

/// Called exactly once with the outcome of a pick, on any thread.
pub type PickDone = Box<dyn FnOnce(Picked) + Send>;

/// How this platform picks the file to import.
pub trait ImportPicker: Send + Sync + std::fmt::Debug {
    /// Starts a pick; `done` is called exactly once, now or later, on any thread.
    fn pick(&self, done: PickDone);

    /// Where the file comes from, in one sentence for the Import row of "Your data".
    fn hint(&self) -> String;

    /// Largest file [`open`] reads from this picker.
    fn max_bytes(&self) -> u64 {
        MAX_IMPORT_BYTES
    }
}

/// What the desktop's picker takes: [`ImportPicker::hint`] of [`NewestDataFile`].
pub const NEWEST_FILE_HINT: &str =
    "From the newest data file in your documents or downloads folder.";

/// The desktop's picker: the newest data file in the folders exports go to.
#[derive(Debug, Clone)]
pub struct NewestDataFile {
    folders: Vec<PathBuf>,
}

impl NewestDataFile {
    /// A picker for `folders`; `None` if there are none (then no import is offered).
    #[must_use]
    pub fn new(folders: Vec<PathBuf>) -> Option<Self> {
        (!folders.is_empty()).then_some(Self { folders })
    }

    /// The newest data file, or why there is none.
    #[must_use]
    pub fn find(&self) -> Picked {
        match super::find_newest(&self.folders) {
            Some(path) => Picked::File(PickedFile {
                name: path.display().to_string(),
                path,
                copy: false,
            }),
            None => {
                let places: Vec<String> = self
                    .folders
                    .iter()
                    .map(|f| f.display().to_string())
                    .collect();
                Picked::Failed(format!(
                    "No data file found. Put a {FORMAT}-….json file into {}.",
                    places.join(" or ")
                ))
            }
        }
    }
}

impl ImportPicker for NewestDataFile {
    fn pick(&self, done: PickDone) {
        done(self.find());
    }

    fn hint(&self) -> String {
        NEWEST_FILE_HINT.to_owned()
    }
}

/// Reads and checks what was picked, at most `max_bytes` of it. `None`: the pick was
/// cancelled. A copy is removed here, read or not. Nothing else is written.
///
/// # Errors
///
/// No file was picked (the picker's reason), or the file cannot be read, is too big or fails
/// [`super::parse`]: "`name` cannot be imported: why".
#[must_use]
pub fn open(picked: Picked, max_bytes: u64) -> Option<Result<(String, DataFile), String>> {
    let file = match picked {
        Picked::Cancelled => return None,
        Picked::Failed(why) => return Some(Err(why)),
        Picked::File(file) => file,
    };
    let result = super::read_at_most(&file.path, max_bytes);
    if file.copy {
        let _ = fs::remove_file(&file.path);
    }
    Some(
        result
            .map(|data| (file.name.clone(), data))
            .map_err(|why| format!("{} cannot be imported: {why}", file.name)),
    )
}
