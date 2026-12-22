//! Files the app found for its own chooser, where the platform has no file dialog: data files and
//! workout files alike. The driver lists them, the model shows them newest first.

use std::path::PathBuf;

use fennecpace_core::session::UnixMillis;

use super::local_time::{self, UtcOffset};
use super::view::ImportFileRow;

/// Shown while a file is written.
pub const WRITING: &str = "Writing the file…";
/// Shown while a file is looked for and read.
pub const READING: &str = "Reading the file…";

/// A file found.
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

impl FoundFile {
    /// A row of the chooser: the file name, and its date in local time and size.
    #[must_use]
    pub fn row(&self) -> ImportFileRow {
        let size = size_text(self.bytes);
        let detail = match self.modified {
            Some(at) => {
                let c = local_time::civil(at, self.utc_offset);
                format!(
                    "{} {:02}:{:02} · {size}",
                    local_time::date(at, self.utc_offset),
                    c.hour,
                    c.minute
                )
            }
            None => size,
        };
        ImportFileRow {
            name: self.name.clone(),
            detail,
        }
    }
}

/// What the chooser offers: the files found and the folders looked in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileChoices {
    /// The files, in any order (shown newest first).
    pub files: Vec<FoundFile>,
    /// The folders that were looked in, as shown.
    pub folders: Vec<String>,
}

impl FileChoices {
    /// Newest first; a file without a time last; then by name.
    pub fn newest_first(&mut self) {
        self.files.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.name.cmp(&b.name))
        });
    }

    /// The file at `index` of the list as shown: where it is, and that as text.
    #[must_use]
    pub fn chosen(&self, index: i32) -> Option<(PathBuf, String)> {
        let path = &self.files.get(usize::try_from(index).ok()?)?.path;
        Some((path.clone(), path.display().to_string()))
    }

    /// What the chooser says when it found no file: of which `kind` ("data"), and where it
    /// looked for which names (`pattern`). Empty when there are files.
    #[must_use]
    pub fn empty_text(&self, kind: &str, pattern: &str) -> String {
        if !self.files.is_empty() {
            String::new()
        } else if self.folders.is_empty() {
            format!("No {kind} file found.")
        } else {
            format!(
                "No {kind} file found. FennecPace looked for {pattern} in {}.",
                self.folders.join(" and ")
            )
        }
    }
}

/// "840 kB", "2.3 MB", "120 MB": a size as the chooser shows it.
#[must_use]
pub fn size_text(bytes: u64) -> String {
    const KB: u64 = 1000;
    const MB: u64 = 1000 * KB;
    if bytes < MB {
        format!("{} kB", bytes.div_ceil(KB))
    } else if bytes < 10 * MB {
        // One decimal, rounded.
        let tenths = (bytes + MB / 20) / (MB / 10);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else {
        format!("{} MB", (bytes + MB / 2) / MB)
    }
}
