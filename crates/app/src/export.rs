//! Where an exported report goes. The model hands over a file name and the text; the platform
//! decides what "where the user finds it" means.
//!
//! - Desktop ([`FileExporter`]): the file is written into the user's documents folder, or the
//!   downloads folder, or as a last resort next to the settings file, and the path is shown.
//! - Android: the platform crate implements [`ReportExporter`] itself: it writes the file into
//!   the app's storage and opens the system share sheet.

use std::fmt::Debug;
use std::io::Write as _;
use std::path::{Path, PathBuf};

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
        let home = absolute_env(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let user_dirs = home
            .as_ref()
            .filter(|_| cfg!(all(unix, not(target_os = "macos"))))
            .and_then(|home| {
                let config =
                    absolute_env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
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

fn absolute_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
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
/// The folder does not exist or cannot be written, or every name is taken.
pub fn write_new(folder: &Path, file_name: &str, contents: &str) -> std::io::Result<PathBuf> {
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
            Ok(mut file) => {
                file.write_all(contents.as_bytes())?;
                file.flush()?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many reports of the same name",
    ))
}

impl ReportExporter for FileExporter {
    fn export(&self, file_name: &str, contents: &str) -> Result<String, String> {
        let mut last = "no folder to write to".to_owned();
        for folder in &self.folders {
            match write_new(folder, file_name, contents) {
                Ok(path) => return Ok(format!("Saved as {}", path.display())),
                Err(error) => last = format!("{}: {error}", folder.display()),
            }
        }
        Err(last)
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
    fn never_overwrites_and_numbers_the_copies() {
        let dir = scratch("copies");
        assert_eq!(
            write_new(&dir, "report.json", "one").expect("first"),
            dir.join("report.json")
        );
        assert_eq!(
            write_new(&dir, "report.json", "two").expect("second"),
            dir.join("report-2.json")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("report.json")).expect("readable"),
            "one"
        );
        // No extension: the number goes at the end.
        assert_eq!(
            write_new(&dir, "plain", "a").expect("plain"),
            dir.join("plain")
        );
        assert_eq!(
            write_new(&dir, "plain", "b").expect("plain again"),
            dir.join("plain-2")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gives_up_after_the_last_copy() {
        let dir = scratch("full");
        for _ in 0..MAX_COPIES {
            write_new(&dir, "r.json", "").expect("room");
        }
        let error = write_new(&dir, "r.json", "").expect_err("full");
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
}
