//! The model's side of workout files: intents, the driver's answers, the view.

use fennecpace_core::features::Feature;
use fennecpace_core::workout::model::Workout;

use super::super::App;
use super::super::toasts::ToastKey;
use super::super::types::Command;
use super::super::view::{ToastTone, WorkoutShareView};
use super::{Context, FileAnswer, MachineRange, REFUSED, ShareIntent};

impl App {
    /// The library's export and import entries are offered.
    fn sharing_on(&self) -> bool {
        self.feature(Feature::WorkoutSharing)
    }

    /// The machine's range for the notes of the import sheet: the connected machine's, else
    /// what the last connected treadmill reported. Display only.
    fn share_machine(&self) -> MachineRange {
        if self.capabilities.is_some() {
            return MachineRange {
                speed_max: self.speed_range().map(|r| r.maximum()),
                incline_max: self.incline_range().map(|r| r.maximum()),
            };
        }
        self.saved
            .last_machine()
            .map(|d| {
                let m = &d.learned.machine;
                MachineRange {
                    speed_max: u16::try_from(m.speed_max).ok().filter(|&v| v > 0),
                    incline_max: i16::try_from(m.incline_max)
                        .ok()
                        .filter(|_| m.incline_max > m.incline_min),
                }
            })
            .unwrap_or_default()
    }

    fn share_toast(&mut self, toast: Result<(String, String), (String, String)>) {
        let (tone, (title, text)) = match toast {
            Ok(t) => (ToastTone::Info, t),
            Err(t) => (ToastTone::Warning, t),
        };
        self.toasts.push(ToastKey::WorkoutFile, &title, &text, tone);
    }

    /// The list entry at `index`, cloned.
    fn share_entry(&self, index: i32) -> Option<Workout> {
        let index = usize::try_from(index).ok()?;
        self.catalogue.entry(index).map(|e| e.workout.clone())
    }

    pub(in crate::model) fn share_intent(&mut self, intent: ShareIntent) {
        match intent {
            ShareIntent::StartSelecting => {
                if self.sharing_on() {
                    self.share.start_selecting();
                }
            }
            ShareIntent::Toggle(index) => {
                let key = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.catalogue.entry(i))
                    .map(|e| e.key.to_owned());
                if let Some(key) = key {
                    self.share.toggle(&key);
                }
            }
            ShareIntent::ExportSelected => {
                if !self.sharing_on() {
                    return;
                }
                let ticked = self.share.ticked();
                let list: Vec<Workout> = self
                    .catalogue
                    .entries()
                    .filter(|e| ticked.iter().any(|k| k == e.key))
                    .map(|e| e.workout.clone())
                    .collect();
                if !list.is_empty() {
                    self.share.export_started();
                    self.out.push(Command::ExportWorkouts(list));
                }
            }
            ShareIntent::ExportOne(index) => {
                if !self.sharing_on() || !self.share.idle() {
                    return;
                }
                if let Some(workout) = self.share_entry(index) {
                    self.share.export_started();
                    self.out.push(Command::ExportWorkouts(vec![workout]));
                }
            }
            ShareIntent::Import => {
                if !self.sharing_on() || !self.share.idle() {
                    return;
                }
                if self.run.is_some() {
                    self.share_toast(Err((
                        "Workouts not imported".to_owned(),
                        REFUSED.to_owned(),
                    )));
                } else {
                    self.share.finding();
                    self.out.push(Command::FindWorkoutFile);
                }
            }
            ShareIntent::Choose(index) => {
                if self.run.is_some() {
                    self.share.cancel();
                    self.share_toast(Err((
                        "Workouts not imported".to_owned(),
                        REFUSED.to_owned(),
                    )));
                } else if let Some((path, name)) = self.share.choose(index) {
                    self.out.push(Command::OpenWorkoutFile { path, name });
                }
            }
            ShareIntent::CancelSelecting | ShareIntent::CancelChoice | ShareIntent::Cancel => {
                self.share.cancel();
            }
            ShareIntent::SetTicked(index, on) => self.share.set_ticked(index, on),
            ShareIntent::Rename(index, name) => self.share.rename(index, name),
            ShareIntent::Confirm => {
                if self.run.is_some() {
                    self.share.cancel();
                    self.share_toast(Err((
                        "Workouts not imported".to_owned(),
                        REFUSED.to_owned(),
                    )));
                    return;
                }
                // A save of the editor's draft is on its way to the store: the import waits
                // for it, so the two writes never cross.
                if self.catalogue.saving() {
                    return;
                }
                let Some(list) = self.share.confirm(self.catalogue.saved()) else {
                    return;
                };
                let added = self.catalogue.add_imported(list);
                self.save_workouts();
                let text = if added == 1 {
                    "1 workout added to your library.".to_owned()
                } else {
                    format!("{added} workouts added to your library.")
                };
                self.share_toast(Ok(("Workouts imported".to_owned(), text)));
            }
        }
    }

    pub(in crate::model) fn share_answer(&mut self, answer: FileAnswer) {
        let zones = self.zone_table().into_owned();
        let toast = self.share.answer(answer, self.catalogue.saved(), &zones);
        if self.run.is_some() && self.share.reviewing() {
            // A run was opened while the file was read: let it go.
            self.share.cancel();
            self.share_toast(Err((
                "Workouts not imported".to_owned(),
                REFUSED.to_owned(),
            )));
            return;
        }
        if let Some(toast) = toast {
            self.share_toast(toast);
        }
    }

    pub(in crate::model) fn share_view(&self) -> WorkoutShareView {
        let entries: Vec<String> = self.catalogue.entries().map(|e| e.key.to_owned()).collect();
        let ctx = Context {
            saved: self.catalogue.saved(),
            caps: self.settings.caps(),
            machine: self.share_machine(),
            units: self.settings.units,
        };
        self.share.view(self.sharing_on(), &entries, &ctx)
    }
}
