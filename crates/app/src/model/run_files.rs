//! Run files and the summary of a finished run: what is read into the History, and where the
//! summary goes.

use super::history::{ImportRefused, StoredRun};
use super::toasts::ToastKey;
use super::types::Command;
use super::view::ToastTone;
use super::{App, history, local_time, view};
use crate::run_export::RunFormat;

impl App {
    /// A run file handed to the app from outside ("Open with", a double click): read as if
    /// picked with "Import run", or refused with a notice and let go. Nothing is read during
    /// a run.
    pub(in crate::model) fn run_file_opened(&mut self, file: crate::backup::pick::PickedFile) {
        let refused = self
            .run
            .is_some()
            .then_some("Finish your run first, then open the file again.");
        match refused {
            Some(why) => {
                if file.copy {
                    self.out.push(Command::DiscardWorkoutFile(file.path));
                }
                self.toasts.push(
                    ToastKey::RunFile,
                    "Run not imported",
                    why,
                    ToastTone::Warning,
                );
            }
            None => self.out.push(Command::OpenRunFile {
                path: file.path,
                name: file.name,
                copy: file.copy,
            }),
        }
    }

    /// A picked run file was read: its run goes into the History and its store, selected; a
    /// run that is listed already, or a file that is no run, is said and changes nothing.
    /// One that comes after a run was started (the file dialog was still open) is refused.
    pub(super) fn run_file_read(&mut self, read: Result<Box<StoredRun>, String>) {
        let (title, text, tone) = match read {
            Ok(_) if self.run.is_some() => (
                "Run not imported".to_owned(),
                "Finish your run first, then import the file again.".to_owned(),
                ToastTone::Warning,
            ),
            Err(why) => ("Run not imported".to_owned(), why, ToastTone::Warning),
            Ok(run) => {
                let name = run.info.name.clone();
                let date = local_time::date(run.info.start, run.info.utc_offset);
                let undo = self.history.can_undo();
                match self.history.import((*run).clone()) {
                    Err(ImportRefused::Listed) => (
                        "Run not imported".to_owned(),
                        format!("{name} of {date} is in your History already."),
                        ToastTone::Warning,
                    ),
                    Err(ImportRefused::Full) => (
                        "Run not imported".to_owned(),
                        format!(
                            "The History is full ({} runs). Delete one, then import again.",
                            history::MAX_RUNS
                        ),
                        ToastTone::Warning,
                    ),
                    Ok(()) => {
                        if undo && !self.history.can_undo() {
                            // This very run was deleted: its kept file makes way for the new.
                            self.out.push(Command::ForgetDeletedRun);
                        }
                        self.out.push(Command::SaveRun(run));
                        self.want_series();
                        (
                            "Run imported".to_owned(),
                            format!("{name} of {date}."),
                            ToastTone::Info,
                        )
                    }
                }
            }
        };
        self.toasts.push(ToastKey::RunFile, &title, &text, tone);
    }

    /// Selects the finished run in the history, where the export reads the selected run.
    pub(super) fn select_finished(&mut self) -> bool {
        let Some(index) = self
            .finished
            .as_ref()
            .and_then(|f| self.history.index_of(f.id))
        else {
            return false;
        };
        self.history.select(view::int(index));
        true
    }

    /// Finish on the summary: the run is saved already, so this only closes the summary, back
    /// to the page the run was started from. With the setting on, the FIT file is exported
    /// the way the History exports it.
    pub(super) fn finish_summary(&mut self) {
        if self.finished.is_none() {
            return;
        }
        let selected = self.select_finished();
        self.finished = None;
        self.history.dismiss_export();
        if !selected || !self.settings.export_fit_on_finish {
            return;
        }
        if let Some((info, samples)) = self.history.start_export() {
            self.finish_export = true;
            self.out.push(Command::ExportRun {
                info: Box::new(info),
                samples,
                format: RunFormat::Fit,
                ask: false,
            });
        } else {
            self.toasts.push(
                ToastKey::RunExport,
                "FIT file not exported",
                "Another run is being exported. Export this one from the History.",
                ToastTone::Warning,
            );
        }
    }

    /// Discard on the summary: the saved run is deleted for good, with no undo, and the
    /// summary closes.
    pub(super) fn discard_summary(&mut self) {
        let Some(finished) = self.finished.take() else {
            return;
        };
        self.history.dismiss_export();
        if let Some(index) = self.history.index_of(finished.id) {
            // An undo left from the History goes first: the store keeps one deleted run.
            if self.history.dismiss_undo() {
                self.out.push(Command::ForgetDeletedRun);
            }
            if let Some(id) = self.history.delete(view::int(index)) {
                self.out.push(Command::DeleteRun(id));
                self.note_deleted([crate::sync::records::run_key(id)]);
                self.history.dismiss_undo();
                self.out.push(Command::ForgetDeletedRun);
            }
        }
    }
}
