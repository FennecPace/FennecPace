//! How the file to import is picked, per platform, and the one way a picked file is checked.
//!
//! The model only asks for a file ([`Command::FindImport`](crate::model::types::Command)) and
//! gets back what it holds or why not; it never knows how the file was picked. An
//! [`ImportPicker`] does the picking:
//!
//! - desktop: [`SystemDialog`], the system's own file dialog ([`crate::file_dialog`]), from a
//!   thread of its own, answered later. Where no dialog can be opened it answers
//!   [`Picked::Unavailable`] and the app's own chooser takes its place: [`DataFolders`],
//!   which lists the `fennecpace-data-*.json` files in the export folders
//!   ([`ImportPicker::list`]); the user chooses one in the app, and the model asks for that
//!   file by its path;
//! - Android: the system's document picker (in `crates/app-android`), answered later from
//!   another thread with a copy of the chosen document in the app's cache.
//!
//! Whatever was picked goes through [`open`], which reads it with [`super::read_at_most`] and
//! checks the whole file with [`super::parse`]: the same rules and the same messages for every
//! platform. A copy made for the import is removed by [`open`] once it has been read, whatever
//! the outcome; the checked content is held in memory until the user answers.

use std::fs;
use std::path::PathBuf;

use super::{DataFile, MAX_IMPORT_BYTES};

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
    /// The platform's picker could not be opened (why, for the log): the picker's
    /// [`ImportPicker::fallback`] takes its place, if it has one.
    Unavailable(String),
}

impl Picked {
    /// What `read` makes of the picked file. `None`: the pick was cancelled. A copy made for
    /// the pick is removed, read or not.
    ///
    /// # Errors
    ///
    /// No file was picked (the picker's reason), or `read` refused it: "`name` cannot be
    /// imported: why".
    pub fn read<T>(
        self,
        read: impl FnOnce(&PickedFile) -> Result<T, String>,
    ) -> Option<Result<T, String>> {
        let file = match self {
            Self::Cancelled => return None,
            Self::Failed(why) => return Some(Err(why)),
            Self::Unavailable(why) => {
                return Some(Err(format!("No file dialog could be opened: {why}")));
            }
            Self::File(file) => file,
        };
        let result = read(&file);
        if file.copy {
            let _ = fs::remove_file(&file.path);
        }
        Some(result.map_err(|why| format!("{} cannot be imported: {why}", file.name)))
    }
}

/// Called exactly once with the outcome of a pick, on any thread.
pub type PickDone = Box<dyn FnOnce(Picked) + Send>;

/// How this platform picks the file to import.
pub trait ImportPicker: Send + Sync + std::fmt::Debug {
    /// Starts a pick; `done` is called exactly once, now or later, on any thread.
    fn pick(&self, done: PickDone);

    /// Starts a pick of a workout file ([`crate::workout_file`]); as [`Self::pick`], which it
    /// is unless the platform's picker filters by file type.
    fn pick_workouts(&self, done: PickDone) {
        self.pick(done);
    }

    /// Starts a pick of a run file ([`crate::run_file`]); as [`Self::pick`], which it is
    /// unless the platform's picker filters by file type.
    fn pick_runs(&self, done: PickDone) {
        self.pick(done);
    }

    /// Where the file comes from, in one sentence for the Import row of "Your data".
    fn hint(&self) -> String;

    /// Largest file [`open`] reads from this picker.
    fn max_bytes(&self) -> u64 {
        MAX_IMPORT_BYTES
    }

    /// The files for the app's own chooser, if this platform lets the user choose in the app;
    /// then [`Self::pick`] is not used. `None` (the default): the platform's picker chooses.
    fn list(&self) -> Option<Listing> {
        None
    }

    /// The files for the app's own chooser when [`Self::pick`] answered
    /// [`Picked::Unavailable`]. `None` (the default): no chooser, the import fails.
    fn fallback(&self) -> Option<Listing> {
        None
    }
}

/// What a picker of the app's own chooser found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    /// The data files, in no particular order.
    pub files: Vec<super::Found>,
    /// The folders looked in.
    pub folders: Vec<PathBuf>,
}

/// What the desktop's picker takes: [`ImportPicker::hint`] of [`SystemDialog`].
pub const DIALOG_HINT: &str = "Choose a data file anywhere on this computer.";

/// What the app's own chooser takes: [`ImportPicker::hint`] of [`DataFolders`].
pub const DESKTOP_HINT: &str = "Choose a data file from your documents or downloads folder.";

/// The desktop's picker: the data files in the folders exports go to, for the user to choose
/// from in the app.
#[derive(Debug, Clone)]
pub struct DataFolders {
    folders: Vec<PathBuf>,
}

impl DataFolders {
    /// A picker for `folders`; `None` if there are none (then no import is offered).
    #[must_use]
    pub fn new(folders: Vec<PathBuf>) -> Option<Self> {
        (!folders.is_empty()).then_some(Self { folders })
    }
}

impl ImportPicker for DataFolders {
    /// Not used: the user chooses from [`ImportPicker::list`]. Answers "cancelled".
    fn pick(&self, done: PickDone) {
        done(Picked::Cancelled);
    }

    fn pick_runs(&self, done: PickDone) {
        done(Picked::Unavailable(
            "this picker lists data files only".to_owned(),
        ));
    }

    fn hint(&self) -> String {
        DESKTOP_HINT.to_owned()
    }

    fn list(&self) -> Option<Listing> {
        Some(Listing {
            files: super::list_data_files(&self.folders),
            folders: self.folders.clone(),
        })
    }
}

/// How [`SystemDialog`] opens the dialog: blocks until the user answers. Runs on a thread of
/// its own, never on the UI's or the driver's.
pub type OpenDialog = fn() -> Picked;

/// The desktop's picker: the system's file dialog, opened from a thread of its own so neither
/// the window nor the driver waits for it. Where it cannot be opened, the app's own chooser of
/// the data files in the export folders takes its place.
#[derive(Debug, Clone)]
pub struct SystemDialog {
    open: OpenDialog,
    open_workouts: OpenDialog,
    open_runs: OpenDialog,
    chooser: DataFolders,
}

impl SystemDialog {
    /// The system's file dialog ([`crate::file_dialog::open_data_file`]), with the chooser of
    /// `folders` in its place where it cannot be opened; `None` if there are no folders.
    #[cfg(any(windows, target_os = "linux"))]
    #[must_use]
    pub fn new(folders: Vec<PathBuf>) -> Option<Self> {
        let mut dialog = Self::with_dialog(folders, crate::file_dialog::open_data_file)?;
        dialog.open_workouts = crate::file_dialog::open_workout_file;
        dialog.open_runs = crate::file_dialog::open_run_file;
        Some(dialog)
    }

    /// The same with `open` as the dialog (tests: a dialog that cannot be opened).
    #[must_use]
    pub fn with_dialog(folders: Vec<PathBuf>, open: OpenDialog) -> Option<Self> {
        DataFolders::new(folders).map(|chooser| Self {
            open,
            open_workouts: open,
            open_runs: open,
            chooser,
        })
    }
}

/// Opens `dialog` on a thread of its own.
fn ask(dialog: OpenDialog, done: PickDone) {
    crate::background::on_own_thread("fennecpace-open-dialog", dialog, done, Picked::Unavailable);
}

impl ImportPicker for SystemDialog {
    fn pick(&self, done: PickDone) {
        ask(self.open, done);
    }

    fn pick_workouts(&self, done: PickDone) {
        ask(self.open_workouts, done);
    }

    fn pick_runs(&self, done: PickDone) {
        ask(self.open_runs, done);
    }

    fn hint(&self) -> String {
        DIALOG_HINT.to_owned()
    }

    fn fallback(&self) -> Option<Listing> {
        self.chooser.list()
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
    picked.read(|file| {
        Ok((
            file.name.clone(),
            super::read_at_most(&file.path, max_bytes)?,
        ))
    })
}
