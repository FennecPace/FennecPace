//! Where an exported report goes. The model hands over a file name and the text; the platform
//! decides what "where the user finds it" means.
//!
//! - Desktop ([`DialogExporter`]): the system's "Save as" dialog asks where, with the name the
//!   app would use; the file is written there and the path is shown. Where no dialog can be
//!   opened, [`FileExporter`] writes it into the user's documents folder, or the downloads
//!   folder, or as a last resort next to the settings file, and the path is shown.
//! - Android: the platform crate implements [`ReportExporter`] itself: it writes the file into
//!   the app's storage and opens the system share sheet.

use std::fmt::Debug;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::ext::env_path;

/// Writes a report where the user finds it.
pub trait ReportExporter: Debug + Send + Sync {
    /// Stores `contents` as `file_name` (a plain file name, no directory).
    ///
    /// Returns one sentence for the user saying where the report went.
    ///
    /// # Errors
    ///
    /// Why it could not be written, in plain words.
    fn export(&self, file_name: &str, contents: &str) -> Result<String, String>;

    /// Stores a file that is not text (a zip, a FIT file) or not a check report as
    /// `file_name`; `kind` says what it is, `mime` is its type for platforms that share the file
    /// rather than save it.
    /// Answers as [`Self::export`]. Every export that is not a check report goes through here.
    ///
    /// An exporter that only knows text takes bytes that are text and refuses the rest.
    ///
    /// # Errors
    ///
    /// Why it could not be written, in plain words.
    fn export_bytes(
        &self,
        kind: FileKind,
        file_name: &str,
        contents: &[u8],
        mime: &str,
    ) -> Result<String, String> {
        let _ = (kind, mime);
        match std::str::from_utf8(contents) {
            Ok(text) => self.export(file_name, text),
            Err(_) => Err("this build cannot export this kind of file".to_owned()),
        }
    }

    /// Saves `contents`, a file of `kind`, as `file_name`, first asking the user where if this platform does (the
    /// desktop's "Save as" dialog). `done` is called exactly once, now or later, on any thread:
    /// where the file went or why not (as [`Self::export`]), or `None` if the user cancelled
    /// (nothing is written, nothing is to be shown). The driver exports through here only.
    ///
    /// The default writes at once: text through [`Self::export`], the rest through
    /// [`Self::export_bytes`].
    fn save(&self, kind: FileKind, file_name: &str, contents: Contents, done: SaveDone) {
        done(Some(match &contents {
            Contents::Text(text) => self.export(file_name, text),
            Contents::Bytes { bytes, mime } => self.export_bytes(kind, file_name, bytes, mime),
        }));
    }
}

/// What is saved: a check report's text, or any other file with its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contents {
    /// A check report.
    Text(String),
    /// Any other file.
    Bytes {
        /// The file.
        bytes: Vec<u8>,
        /// Its type, for platforms that share the file.
        mime: String,
    },
}

impl Contents {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Bytes { bytes, .. } => bytes,
        }
    }

    fn mime(&self) -> &str {
        match self {
            Self::Text(_) => "text/plain",
            Self::Bytes { mime, .. } => mime,
        }
    }
}

/// Called exactly once with how a [`ReportExporter::save`] ended; `None`: cancelled.
pub type SaveDone = Box<dyn FnOnce(Option<Result<String, String>>) + Send>;

/// What a file dialog answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogAnswer {
    /// The file the user chose.
    Path(PathBuf),
    /// The user closed the dialog without choosing.
    Cancelled,
    /// No dialog could be opened, or it ended in an error (why, for the log).
    Unavailable(String),
}

/// How [`DialogExporter`] asks where to save the file of `kind` that the app would call `name`.
/// Blocks until the user answers; called on a thread of its own.
pub type SaveDialog = fn(kind: FileKind, name: &str) -> DialogAnswer;

/// What an exported file is; whoever exports it says so. A platform that keeps exports in its own storage (Android) gives each kind
/// its own folder and count, so that one kind never removes another's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// A report of "Check my treadmill": `fennecpace-check-….json`.
    CheckReport,
    /// The debug info zip: `fennecpace-debug-….zip`.
    DebugInfo,
    /// One run as FIT or TCX: `fennecpace-run-….fit` / `.tcx`.
    Run,
    /// The user's data file: `fennecpace-data-….json`.
    Data,
    /// Workouts to share: `fennecpace-workouts-….fpworkouts`.
    Workouts,
}

impl FileKind {
    /// Every kind.
    pub const ALL: [Self; 5] = [
        Self::CheckReport,
        Self::DebugInfo,
        Self::Run,
        Self::Data,
        Self::Workouts,
    ];

    /// A short stable name of the kind, for platform code (`check`, `debug`, `run`, `data`,
    /// `workouts`).
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::CheckReport => "check",
            Self::DebugInfo => "debug",
            Self::Run => "run",
            Self::Data => "data",
            Self::Workouts => "workouts",
        }
    }
}

/// Most files of one name kept side by side: `name.json`, `name-2.json` up to `name-99.json`.
const MAX_COPIES: u32 = 99;

/// Writes the report into the first of its folders that takes it. Never overwrites a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileExporter {
    folders: Vec<PathBuf>,
}

impl FileExporter {
    /// An exporter that tries these folders in order.
    #[must_use]
    pub const fn new(folders: Vec<PathBuf>) -> Self {
        Self { folders }
    }

    /// The folders of this desktop: documents, downloads, then `fallback` (the settings
    /// folder).
    #[must_use]
    pub fn platform(fallback: Option<PathBuf>) -> Self {
        let home = env_path(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let user_dirs = home
            .as_ref()
            .filter(|_| cfg!(all(unix, not(target_os = "macos"))))
            .and_then(|home| {
                let config = env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
                let text = std::fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
                Some((text, home.clone()))
            });
        let mut folders = Vec::new();
        for (key, plain) in [
            ("XDG_DOCUMENTS_DIR", "Documents"),
            ("XDG_DOWNLOAD_DIR", "Downloads"),
        ] {
            if let Some((text, home)) = &user_dirs
                && let Some(folder) = user_dir(text, key, home)
            {
                folders.push(folder);
            }
            if let Some(home) = &home {
                folders.push(home.join(plain));
            }
        }
        folders.extend(fallback);
        folders.dedup();
        Self { folders }
    }

    /// The folders tried, in order.
    #[must_use]
    pub fn folders(&self) -> &[PathBuf] {
        &self.folders
    }
}

/// The folder `key` names in the text of a `user-dirs.dirs` file: lines like
/// `XDG_DOCUMENTS_DIR="$HOME/Documents"`. `None` if the key is missing, the value is not an
/// absolute path, or it is the home folder itself (how a disabled folder is written).
#[must_use]
pub fn user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let value = text.lines().find_map(|line| {
        let (name, value) = line.trim().split_once('=')?;
        (name.trim() == key).then(|| value.trim().trim_matches('"').to_owned())
    })?;
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    (path.is_absolute() && path != home).then_some(path)
}

/// `file_name` reduced to a plain file name: path separators and anything else that is not a
/// letter, a digit, `-`, `_` or `.` becomes `_`; a leading dot is replaced too.
#[must_use]
pub fn plain_name(file_name: &str) -> String {
    let mut name: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() || name.starts_with('.') {
        name.insert(0, '_');
    }
    name
}

/// Writes `contents` into `folder` as `file_name`, or as `name-2.ext` and so on if that file
/// exists. Returns the path written.
///
/// # Errors
///
/// The folder does not exist or cannot be written, or every name is taken. Nothing is then
/// left under any of the names.
pub fn write_new_bytes(
    folder: &Path,
    file_name: &str,
    contents: &[u8],
) -> std::io::Result<PathBuf> {
    let name = plain_name(file_name);
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension)),
        _ => (name.as_str(), None),
    };
    for copy in 1..=MAX_COPIES {
        let mut candidate = if copy == 1 {
            stem.to_owned()
        } else {
            format!("{stem}-{copy}")
        };
        if let Some(extension) = extension {
            candidate.push('.');
            candidate.push_str(extension);
        }
        let path = folder.join(candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return fill(file, &path, contents).map(|()| path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many reports of the same name",
    ))
}

/// Writes `contents` into `file`, just made at `path`, down to the disk: a power cut soon after
/// must not leave an empty file where [`write_over`] replaced a good one. Half a file on a full disk is removed.
fn fill(mut file: File, path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let written = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    written.inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })
}

/// Writes `contents` to `path`, which the user chose, over the file there if there is one:
/// that one stays as it was until the new one is complete.
fn write_over(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    // The file itself where the user chose a link to it.
    let Ok(path) = path.canonicalize() else {
        return fill(File::create(path)?, path, contents);
    };
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    let part = path.with_file_name(name);
    if let Ok(file) = File::create_new(&part) {
        fill(file, &part, contents)?;
        if let Ok(old) = path.metadata() {
            let _ = std::fs::set_permissions(&part, old.permissions());
        }
        if std::fs::rename(&part, &path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&part);
    }
    // A folder that takes no new file, or a file that cannot be replaced: written in place.
    std::fs::write(&path, contents)
}

impl ReportExporter for FileExporter {
    fn export(&self, file_name: &str, contents: &str) -> Result<String, String> {
        self.export_bytes(
            FileKind::CheckReport,
            file_name,
            contents.as_bytes(),
            "text/plain",
        )
    }

    fn export_bytes(
        &self,
        _kind: FileKind,
        file_name: &str,
        contents: &[u8],
        _mime: &str,
    ) -> Result<String, String> {
        let mut last = "no folder to write to".to_owned();
        for folder in &self.folders {
            match write_new_bytes(folder, file_name, contents) {
                Ok(path) => return Ok(format!("Saved as {}", path.display())),
                Err(error) => last = format!("{}: {error}", folder.display()),
            }
        }
        Err(last)
    }
}

/// The desktop's exporter: the system's "Save as" dialog asks where, the name the app would
/// use suggested; the file is written there (the dialog asked before replacing one). Where no
/// dialog can be opened, [`FileExporter`] writes it into the usual folder. Cancelled: nothing
/// is written.
#[derive(Debug, Clone)]
pub struct DialogExporter {
    dialog: SaveDialog,
    fallback: FileExporter,
}

impl DialogExporter {
    /// The system's dialog ([`crate::file_dialog::save_file`]), `fallback` where there is none.
    #[cfg(any(windows, target_os = "linux"))]
    #[must_use]
    pub const fn new(fallback: FileExporter) -> Self {
        Self::with_dialog(fallback, crate::file_dialog::save_file)
    }

    /// The same with `dialog` as the dialog (tests).
    #[must_use]
    pub const fn with_dialog(fallback: FileExporter, dialog: SaveDialog) -> Self {
        Self { dialog, fallback }
    }

    /// Asks where and writes the file there, or into the fallback's folder without a dialog.
    /// Blocks until the user answers.
    #[must_use]
    pub fn save_now(
        &self,
        kind: FileKind,
        file_name: &str,
        contents: &Contents,
    ) -> Option<Result<String, String>> {
        match (self.dialog)(kind, &plain_name(file_name)) {
            DialogAnswer::Path(path) => Some(
                write_over(&path, contents.bytes())
                    .map(|()| format!("Saved as {}", path.display()))
                    .map_err(|error| format!("{}: {error}", path.display())),
            ),
            DialogAnswer::Cancelled => None,
            DialogAnswer::Unavailable(why) => {
                eprintln!("fennecpace: no file dialog ({why}); saving into the usual folder");
                Some(
                    self.fallback
                        .export_bytes(kind, file_name, contents.bytes(), contents.mime()),
                )
            }
        }
    }
}

impl ReportExporter for DialogExporter {
    /// Without asking: into the fallback's folder.
    fn export(&self, file_name: &str, contents: &str) -> Result<String, String> {
        self.fallback.export(file_name, contents)
    }

    /// Without asking: into the fallback's folder.
    fn export_bytes(
        &self,
        kind: FileKind,
        file_name: &str,
        contents: &[u8],
        mime: &str,
    ) -> Result<String, String> {
        self.fallback.export_bytes(kind, file_name, contents, mime)
    }

    fn save(&self, kind: FileKind, file_name: &str, contents: Contents, done: SaveDone) {
        let this = self.clone();
        let name = file_name.to_owned();
        crate::background::on_own_thread(
            "fennecpace-save-dialog",
            move || this.save_now(kind, &name, &contents),
            done,
            |why| Some(Err(why)),
        );
    }
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fennecpace-export-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch folder");
        dir
    }

    #[test]
    fn writes_into_the_first_folder_that_exists() {
        let dir = scratch("first");
        let exporter = FileExporter::new(vec![dir.join("missing"), dir.clone()]);
        let said = exporter.export("report.json", "{}\n").expect("written");
        let path = dir.join("report.json");
        assert_eq!(said, format!("Saved as {}", path.display()));
        assert_eq!(std::fs::read_to_string(path).expect("readable"), "{}\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bytes_are_written_as_they_are() {
        let dir = scratch("bytes");
        let exporter = FileExporter::new(vec![dir.clone()]);
        let bytes = [0x0E, 0x20, 0x00, 0xFF, b'.', b'F', b'I', b'T'];
        let said = exporter
            .export_bytes(FileKind::Run, "run.fit", &bytes, "application/octet-stream")
            .expect("written");
        assert_eq!(said, format!("Saved as {}", dir.join("run.fit").display()));
        assert_eq!(std::fs::read(dir.join("run.fit")).expect("readable"), bytes);
        // Empty content is a file too, and a second one does not overwrite the first.
        exporter
            .export_bytes(FileKind::Run, "run.fit", &[], "application/octet-stream")
            .expect("written");
        assert_eq!(std::fs::read(dir.join("run.fit")).expect("kept"), bytes);
        assert!(
            std::fs::read(dir.join("run-2.fit"))
                .expect("second")
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn never_overwrites_and_numbers_the_copies() {
        let dir = scratch("copies");
        assert_eq!(
            write_new_bytes(&dir, "report.json", b"one").expect("first"),
            dir.join("report.json")
        );
        assert_eq!(
            write_new_bytes(&dir, "report.json", b"two").expect("second"),
            dir.join("report-2.json")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("report.json")).expect("readable"),
            "one"
        );
        // No extension: the number goes at the end.
        assert_eq!(
            write_new_bytes(&dir, "plain", b"a").expect("plain"),
            dir.join("plain")
        );
        assert_eq!(
            write_new_bytes(&dir, "plain", b"b").expect("plain again"),
            dir.join("plain-2")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gives_up_after_the_last_copy() {
        let dir = scratch("full");
        for _ in 0..MAX_COPIES {
            write_new_bytes(&dir, "r.json", b"").expect("room");
        }
        let error = write_new_bytes(&dir, "r.json", b"").expect_err("full");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_folder_is_an_error_that_names_the_last_one_tried() {
        assert_eq!(
            FileExporter::new(Vec::new()).export("r.json", ""),
            Err("no folder to write to".to_owned())
        );
        let dir = scratch("none");
        let missing = dir.join("missing");
        let error = FileExporter::new(vec![missing.clone()])
            .export("r.json", "")
            .expect_err("missing folder");
        assert!(error.starts_with(&missing.display().to_string()), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_kind_has_a_key_of_its_own() {
        let keys: std::collections::HashSet<_> = FileKind::ALL.map(FileKind::key).into();
        assert_eq!(keys.len(), FileKind::ALL.len());
    }

    #[test]
    fn file_names_cannot_leave_the_folder() {
        assert_eq!(plain_name("../../etc/passwd"), "_.._.._etc_passwd");
        assert_eq!(plain_name("a\\b:c.json"), "a_b_c.json");
        assert_eq!(plain_name(""), "_");
        assert_eq!(plain_name(".hidden"), "_.hidden");
        assert_eq!(
            plain_name("fennecpace-check-20260101-000000.json"),
            "fennecpace-check-20260101-000000.json"
        );
    }

    #[test]
    fn user_dirs_file_is_read_per_key() {
        let home = Path::new("/home/someone");
        let text = "# comment\nXDG_DOCUMENTS_DIR=\"$HOME/Papers\"\nXDG_DOWNLOAD_DIR=\"/data/dl\"\n\
                    XDG_MUSIC_DIR=\"$HOME/\"\nXDG_VIDEOS_DIR=\"relative\"\n";
        assert_eq!(
            user_dir(text, "XDG_DOCUMENTS_DIR", home),
            Some(PathBuf::from("/home/someone/Papers"))
        );
        assert_eq!(
            user_dir(text, "XDG_DOWNLOAD_DIR", home),
            Some(PathBuf::from("/data/dl"))
        );
        assert_eq!(user_dir(text, "XDG_MUSIC_DIR", home), None, "disabled");
        assert_eq!(user_dir(text, "XDG_VIDEOS_DIR", home), None, "not absolute");
        assert_eq!(user_dir(text, "XDG_PICTURES_DIR", home), None, "missing");
        assert_eq!(user_dir("", "XDG_DOCUMENTS_DIR", home), None);
    }

    /// Where the test dialogs choose: a file of the given name in the temp folder.
    fn chosen(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "fennecpace-save-dialog-{}-{name}",
            std::process::id()
        ))
    }

    fn choose(_: FileKind, name: &str) -> DialogAnswer {
        DialogAnswer::Path(chosen(name))
    }

    fn cancel(_: FileKind, _: &str) -> DialogAnswer {
        DialogAnswer::Cancelled
    }

    fn unavailable(_: FileKind, _: &str) -> DialogAnswer {
        DialogAnswer::Unavailable("no portal".to_owned())
    }

    fn fit(bytes: &[u8]) -> Contents {
        Contents::Bytes {
            bytes: bytes.to_vec(),
            mime: "application/vnd.ant.fit".to_owned(),
        }
    }

    #[test]
    fn the_file_goes_where_the_dialog_says_and_replaces_what_the_user_agreed_to() {
        let folder = scratch("dialog-chosen");
        let exporter = DialogExporter::with_dialog(FileExporter::new(vec![folder.clone()]), choose);
        let name = "fennecpace-run-20261209-0730.fit";
        let path = chosen(name);
        std::fs::write(&path, b"older").expect("written");
        let said = exporter.save_now(FileKind::Run, name, &fit(b"FIT"));
        assert_eq!(said, Some(Ok(format!("Saved as {}", path.display()))));
        assert_eq!(std::fs::read(&path).expect("read"), b"FIT");
        // Nothing in the usual folder.
        assert_eq!(std::fs::read_dir(&folder).expect("folder").count(), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_cancelled_dialog_writes_nothing_and_says_nothing() {
        let folder = scratch("dialog-cancel");
        let exporter = DialogExporter::with_dialog(FileExporter::new(vec![folder.clone()]), cancel);
        assert_eq!(
            exporter.save_now(
                FileKind::Data,
                "fennecpace-data-1.json",
                &Contents::Text("{}".to_owned())
            ),
            None
        );
        assert_eq!(std::fs::read_dir(&folder).expect("folder").count(), 0);
    }

    #[test]
    fn without_a_dialog_the_usual_folder_takes_the_file_and_says_where() {
        let folder = scratch("dialog-none");
        let exporter =
            DialogExporter::with_dialog(FileExporter::new(vec![folder.clone()]), unavailable);
        let said = exporter.save_now(
            FileKind::CheckReport,
            "fennecpace-check-1.json",
            &Contents::Text("{}".to_owned()),
        );
        let path = folder.join("fennecpace-check-1.json");
        assert_eq!(said, Some(Ok(format!("Saved as {}", path.display()))));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "{}");
    }

    #[test]
    fn save_answers_from_a_thread_of_its_own() {
        let folder = scratch("dialog-thread");
        let exporter = DialogExporter::with_dialog(FileExporter::new(vec![folder]), cancel);
        let (tx, rx) = std::sync::mpsc::channel();
        exporter.save(
            FileKind::DebugInfo,
            "fennecpace-debug-1.zip",
            fit(b"zip"),
            Box::new(move |saved| tx.send(saved).expect("listening")),
        );
        let answer = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("answered");
        assert_eq!(answer, None);
    }

    /// A device that is always full takes the file.
    #[cfg(target_os = "linux")]
    #[test]
    fn half_a_file_on_a_full_disk_is_removed() {
        let dir = scratch("full-disk");
        let path = dir.join("run.fit");
        std::fs::write(&path, "half").expect("written");
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("opened");
        let error = fill(full, &path, b"FIT").expect_err("no room");
        assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_file_keeps_its_link_and_its_permissions() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = scratch("replace");
        let (file, link) = (dir.join("real.json"), dir.join("link.json"));
        std::fs::write(&file, "older").expect("written");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("set");
        symlink(&file, &link).expect("linked");
        write_over(&link, b"newer").expect("replaced");
        assert!(link.is_symlink());
        assert_eq!(std::fs::read(&file).expect("read"), b"newer");
        let mode = file.metadata().expect("there").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).expect("folder").count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_is_written_in_place_where_no_part_can_be_made() {
        let dir = scratch("in-place");
        let path = dir.join("data.json");
        std::fs::write(&path, "a longer older file").expect("written");
        let taken = dir.join("data.json.part");
        std::fs::write(&taken, "the user's own").expect("written");
        write_over(&path, b"newer").expect("replaced");
        assert_eq!(std::fs::read(&path).expect("read"), b"newer");
        assert_eq!(std::fs::read(&taken).expect("read"), b"the user's own");
        let _ = std::fs::remove_dir_all(dir);
    }
}
