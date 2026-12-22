//! "Your data" in Settings: export of the user's data file and import of one (the file and
//! its rules are in [`crate::backup`]). This module holds where an export or import stands;
//! the files are read and written by the driver.
//!
//! An import goes in two steps: the platform picks the file (see [`crate::backup::pick`]), the
//! driver checks it and reports what it holds ([`Preview`]), or that none was picked; the user
//! confirms with the counts and the file name in front of them; only then is anything written.
//! It is refused (with a message, nothing asked of the driver) while a treadmill is connected
//! or a run is open; the model checks that at every step.
//!
//! On the desktop the system's file dialog picks the file, from anywhere. Where no dialog can be
//! opened, the user picks in the app itself: the driver lists the data files it finds
//! ([`FileChoices`]), the app shows them newest first (name, date in local time, size) and
//! the user chooses one or cancels; an empty list says where the app looked. The chosen file
//! then goes through the same check as any picked file. A file that went away or cannot be
//! read between the list and the choice fails that check with its reason.

use std::path::PathBuf;

use super::found_files::{FileChoices, FoundFile, READING, WRITING};
use super::text::counted;
use super::view::DataView;

/// What a checked data file holds, for the confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    /// Where the file is, as shown to the user.
    pub file: String,
    /// Saved workouts in the file.
    pub workouts: usize,
    /// Saved devices in the file.
    pub devices: usize,
    /// Runs in the file.
    pub runs: usize,
    /// What the import replaces: a data file, or the phone transfer's codes.
    pub scope: crate::backup::Scope,
}

/// Where an export or import stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Stage {
    /// Nothing under way.
    #[default]
    Idle,
    /// The driver writes the data file.
    Exporting,
    /// The platform picks a file to import (on Android the system's picker is open), then the
    /// driver checks it.
    Finding,
    /// The user chooses a file from the list (desktop), newest first.
    Choose(FileChoices),
    /// A checked file waits for the user's answer.
    Confirm(Preview),
    /// The driver applies the confirmed file.
    Applying,
}

/// Why an import is refused now, and the way out. It also stands without a title.
pub const REFUSED: &str = "A treadmill is connected. Open Devices, press Disconnect, then try \
                           again.";

/// Export and import of the user's data.
#[derive(Debug, Clone, Default)]
pub struct DataTransfer {
    stage: Stage,
    /// The last result: what happened, or why not.
    result: Option<Result<String, String>>,
    /// This platform can pick a file to import.
    import_available: bool,
    /// Where the platform's picker takes the file from (see `ImportPicker::hint`).
    import_hint: String,
}

impl DataTransfer {
    /// A transfer; `import`: where the platform's picker takes the file from, `None` if the
    /// platform has no place to import from.
    #[must_use]
    pub fn new(import: Option<String>) -> Self {
        Self {
            import_available: import.is_some(),
            import_hint: import.unwrap_or_default(),
            ..Self::default()
        }
    }

    /// Whether the platform can import.
    #[must_use]
    pub const fn import_available(&self) -> bool {
        self.import_available
    }

    /// Whether nothing is under way, so a new export or import may start.
    #[must_use]
    pub fn idle(&self) -> bool {
        self.stage == Stage::Idle
    }

    /// An export starts.
    pub fn export_started(&mut self) {
        self.stage = Stage::Exporting;
        self.result = None;
    }

    /// The export finished.
    pub fn exported(&mut self, result: Result<String, String>) {
        if self.stage == Stage::Exporting {
            self.stage = Stage::Idle;
            self.result = Some(result);
        }
    }

    /// The user cancelled the "Save as" dialog of the export: nothing was written, nothing to
    /// show.
    pub fn export_cancelled(&mut self) {
        if self.stage == Stage::Exporting {
            self.stage = Stage::Idle;
        }
    }

    /// The search for a file to import starts.
    pub fn finding(&mut self) {
        self.stage = Stage::Finding;
        self.result = None;
    }

    /// The import is refused: `why`.
    pub fn refuse(&mut self, why: &str) {
        self.stage = Stage::Idle;
        self.result = Some(Err(why.to_owned()));
    }

    /// The driver found and checked a file, or says why there is none to import.
    pub fn ready(&mut self, preview: Result<Preview, String>) {
        if self.stage != Stage::Finding {
            return;
        }
        match preview {
            Ok(preview) => self.stage = Stage::Confirm(preview),
            Err(why) => self.refuse(&why),
        }
    }

    /// The driver listed the data files for the app's own chooser: they are shown, newest
    /// first, for the user to choose from.
    pub fn choices(&mut self, mut choices: FileChoices) {
        if self.stage != Stage::Finding {
            return;
        }
        choices.newest_first();
        self.stage = Stage::Choose(choices);
    }

    /// The user chose the file at `index` of the list as shown: where it is, to be read and
    /// checked. `None` (and nothing changes) for an index not in the list or no list open.
    pub fn choose(&mut self, index: i32) -> Option<(PathBuf, String)> {
        let Stage::Choose(choices) = &self.stage else {
            return None;
        };
        let chosen = choices.chosen(index)?;
        self.stage = Stage::Finding;
        Some(chosen)
    }

    /// The user closed the list without choosing: whether a list was open.
    pub fn cancel_choice(&mut self) -> bool {
        if matches!(self.stage, Stage::Choose(_)) {
            self.stage = Stage::Idle;
            true
        } else {
            false
        }
    }

    /// The user closed the picker without choosing a file: back to where the import started,
    /// with nothing to say.
    pub fn nothing_picked(&mut self) {
        if self.stage == Stage::Finding {
            self.stage = Stage::Idle;
        }
    }

    /// The user confirmed: whether a checked file was waiting (it is applied now).
    pub fn confirm(&mut self) -> bool {
        if matches!(self.stage, Stage::Confirm(_)) {
            self.stage = Stage::Applying;
            true
        } else {
            false
        }
    }

    /// The user said no: whether a checked file was waiting (it is let go).
    pub fn cancel(&mut self) -> bool {
        if matches!(self.stage, Stage::Confirm(_)) {
            self.stage = Stage::Idle;
            true
        } else {
            false
        }
    }

    /// Whether a checked file waits for the user's answer.
    #[must_use]
    pub const fn confirming(&self) -> bool {
        matches!(self.stage, Stage::Confirm(_))
    }

    /// Whether a confirmed file is being applied.
    #[must_use]
    pub fn applying(&self) -> bool {
        self.stage == Stage::Applying
    }

    /// The import finished.
    pub fn imported(&mut self, result: Result<String, String>) {
        if self.stage == Stage::Applying {
            self.stage = Stage::Idle;
            self.result = Some(result);
        }
    }

    /// The view of the Settings section.
    #[must_use]
    pub fn view(&self) -> DataView {
        let (ok, message) = match &self.result {
            Some(Ok(text)) => (true, text.clone()),
            Some(Err(text)) => (false, text.clone()),
            None => (false, String::new()),
        };
        let confirm = match &self.stage {
            Stage::Confirm(preview) => Some(preview),
            Stage::Idle
            | Stage::Exporting
            | Stage::Finding
            | Stage::Choose(_)
            | Stage::Applying => None,
        };
        let choose = match &self.stage {
            Stage::Choose(choices) => Some(choices),
            _ => None,
        };
        DataView {
            import_available: self.import_available,
            import_hint: self.import_hint.clone(),
            busy: !matches!(
                self.stage,
                Stage::Idle | Stage::Confirm(_) | Stage::Choose(_)
            ),
            busy_text: match self.stage {
                Stage::Exporting => WRITING.to_owned(),
                Stage::Finding => READING.to_owned(),
                Stage::Applying => "Importing…".to_owned(),
                Stage::Idle | Stage::Confirm(_) | Stage::Choose(_) => String::new(),
            },
            ok,
            message,
            confirm_open: confirm.is_some(),
            confirm_file: confirm.map(|p| p.file.clone()).unwrap_or_default(),
            confirm_counts: confirm.map(confirm_counts).unwrap_or_default(),
            confirm_partial: confirm
                .is_some_and(|p| p.scope == crate::backup::Scope::SettingsAndWorkouts),
            choose_open: choose.is_some(),
            choose_files: choose
                .map(|c| c.files.iter().map(FoundFile::row).collect())
                .unwrap_or_default(),
            choose_empty: choose
                .map(|c| c.empty_text("data", "fennecpace-data-….json"))
                .unwrap_or_default(),
        }
    }
}

/// What the confirmation counts: everything in a data file, the workouts of the codes.
fn confirm_counts(preview: &Preview) -> String {
    match preview.scope {
        crate::backup::Scope::Everything => {
            crate::backup::counts(preview.workouts, preview.devices, preview.runs)
        }
        crate::backup::Scope::SettingsAndWorkouts => {
            counted(preview.workouts, "workout", "workouts")
        }
    }
}
