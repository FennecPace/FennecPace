//! The model's side of workout files: intents, the driver's answers, the view.

use fennecpace_core::features::Feature;
use fennecpace_core::workout::model::Workout;

use super::super::App;
use super::super::toasts::ToastKey;
use super::super::types::Command;
use super::super::view::{ToastTone, WorkoutShareView};
use super::zwo::{FormatSheet, PaceEdit, RacePaces, ZwiftPace};
use super::{
    BUSY, Context, FileAnswer, MachineRange, NOT_A_WORKOUT_FILE, REFUSED, SWITCHED_OFF, ShareIntent,
};
use crate::backup::pick::Picked;
use crate::workout_file::is_workout_file_name;
use crate::zwo::{Race, is_zwo_file_name};

impl App {
    /// The library's export and import entries are offered.
    fn sharing_on(&self) -> bool {
        self.feature(Feature::WorkoutSharing)
    }

    /// The History offers the selected run as a `.zwo` file.
    pub(in crate::model) fn can_export_run_zwo(&self) -> bool {
        self.sharing_on() && self.settings.zwo_workouts && self.history.selected_moved()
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

    /// The Zwift pace a sheet starts from.
    fn zwift_pace(&self) -> ZwiftPace {
        ZwiftPace::new(
            self.settings.zwo_race,
            *self.settings.zwo_paces,
            self.settings.pace_zones.threshold_pace(),
        )
    }

    /// Stores the race and the paces, if they changed.
    fn store_zwift_pace(&mut self, race: Race, paces: RacePaces) {
        if (self.settings.zwo_race, *self.settings.zwo_paces) != (race, paces) {
            (self.settings.zwo_race, *self.settings.zwo_paces) = (race, paces);
            self.save();
        }
    }

    /// The Zwift pace changed on the Settings page. A refused text is said and changes nothing.
    pub(in crate::model) fn edit_zwo_pace(&mut self, edit: &PaceEdit) {
        if !self.settings.zwo_workouts {
            return;
        }
        let mut next = self.zwift_pace();
        // The page shows no estimate: the first press with no pace stored takes it.
        if matches!(edit, PaceEdit::Step(_))
            && next.paces.get(next.race).is_none()
            && next.pace().is_some()
        {
            next.paces = next.accepted();
        } else {
            next.edit(edit, self.settings.units);
        }
        if next.error.is_empty() {
            self.store_zwift_pace(next.race, next.paces);
        } else {
            self.share_toast(Err(("Pace not changed".to_owned(), next.error)));
        }
    }

    /// "Export" of `list`: at once, or through the sheet that asks for the kind of file.
    fn export_workouts(&mut self, list: Vec<Workout>, back: Option<Vec<String>>) {
        if self.settings.zwo_workouts {
            let zwift_pace = self.zwift_pace();
            self.share
                .ask_format(FormatSheet::new(list, back, zwift_pace));
        } else {
            self.share.export_started();
            self.out.push(Command::ExportWorkouts(list));
        }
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
                    let back = ticked.to_vec();
                    self.export_workouts(list, Some(back));
                }
            }
            ShareIntent::ExportOne(index) => {
                if !self.sharing_on() || !self.share.idle() {
                    return;
                }
                if let Some(workout) = self.share_entry(index) {
                    self.export_workouts(vec![workout], None);
                }
            }
            ShareIntent::ExportRunZwo => {
                if self.can_export_run_zwo()
                    && self.share.idle()
                    && let Some(workout) = self.history.selected_as_workout()
                {
                    let sheet = FormatSheet::only_zwo(workout, self.zwift_pace());
                    self.share.ask_format(sheet);
                }
            }
            ShareIntent::SetZwo(on) => self.share.set_zwo(on),
            ShareIntent::ZwiftPace(edit) => {
                let zones = self.zone_table().into_owned();
                self.share.edit_zwift_pace(
                    &edit,
                    self.settings.units,
                    self.catalogue.saved(),
                    &zones,
                );
            }
            ShareIntent::ExportFormat => {
                let Some(sheet) = self.share.take_format() else {
                    return;
                };
                match (sheet.zwo, sheet.zwift_pace.own(), sheet.workouts.first()) {
                    (true, Some(own), Some(workout)) => {
                        self.store_zwift_pace(own.race, sheet.zwift_pace.accepted());
                        self.out.push(Command::ExportZwo(workout.clone(), own));
                    }
                    _ => self.out.push(Command::ExportWorkouts(sheet.workouts)),
                }
            }
            ShareIntent::CancelFormat => self.share.cancel_format(),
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
                    self.out.push(Command::OpenWorkoutFile {
                        path,
                        name,
                        copy: false,
                    });
                }
            }
            ShareIntent::CancelSelecting | ShareIntent::CancelChoice => {
                self.share.cancel();
            }
            ShareIntent::Cancel => {
                if self.share.reviewing() {
                    self.transfer_import_answered(false);
                }
                self.share.cancel();
            }
            ShareIntent::Opened(picked) => self.share_opened(picked),
            ShareIntent::SetTicked(index, on) => self.share.set_ticked(index, on),
            ShareIntent::Rename(index, name) => self.share.rename(index, name),
            ShareIntent::Confirm => {
                if self.run.is_some() {
                    self.transfer_import_answered(false);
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
                let zwift_pace = self.share.zwift_pace().cloned();
                let Some(list) = self.share.confirm(self.catalogue.saved()) else {
                    return;
                };
                if let Some(zwift_pace) = zwift_pace {
                    self.store_zwift_pace(zwift_pace.race, zwift_pace.accepted());
                }
                let added = self.catalogue.add_imported(list);
                self.save_workouts();
                self.transfer_import_answered(true);
                let text = if added == 1 {
                    "1 workout added to your library.".to_owned()
                } else {
                    format!("{added} workouts added to your library.")
                };
                self.share_toast(Ok(("Workouts imported".to_owned(), text)));
            }
        }
    }

    /// A file handed to the app from outside: read and offered in the import sheet as if it
    /// had been picked with "Import workouts", or refused with a notice (that covers nothing
    /// on the run screen) and let go. Nothing is read during a run.
    fn share_opened(&mut self, picked: Picked) {
        let file = match picked {
            Picked::Cancelled => return,
            Picked::Failed(why) | Picked::Unavailable(why) => {
                self.share_toast(Err(("Workouts not imported".to_owned(), why)));
                return;
            }
            Picked::File(file) => file,
        };
        if !file.path.as_os_str().is_empty() && crate::run_file::is_run_file_name(&file.name) {
            self.run_file_opened(file);
            return;
        }
        let named = !file.path.as_os_str().is_empty()
            && (is_workout_file_name(&file.name) || is_zwo_file_name(&file.name));
        let refused = if !self.sharing_on() {
            Some(SWITCHED_OFF.to_owned())
        } else if self.run.is_some() {
            Some(REFUSED.to_owned())
        } else if !named {
            Some(if file.name.is_empty() {
                format!("The file cannot be imported: {NOT_A_WORKOUT_FILE}.")
            } else {
                format!("{} cannot be imported: {NOT_A_WORKOUT_FILE}.", file.name)
            })
        } else if !self.share.idle() {
            Some(BUSY.to_owned())
        } else {
            None
        };
        if let Some(why) = refused {
            if file.copy && !file.path.as_os_str().is_empty() {
                self.out.push(Command::DiscardWorkoutFile(file.path));
            }
            self.share_toast(Err(("Workouts not imported".to_owned(), why)));
            return;
        }
        self.share.finding();
        self.out.push(Command::OpenWorkoutFile {
            path: file.path,
            name: file.name,
            copy: file.copy,
        });
    }

    pub(in crate::model) fn share_answer(&mut self, answer: FileAnswer) {
        let zones = self.zone_table().into_owned();
        let toast = match answer {
            FileAnswer::Zwo(name, file) => {
                let zwift_pace = self.zwift_pace();
                self.share
                    .offer_zwo(name, file, zwift_pace, self.catalogue.saved(), &zones);
                None
            }
            other => self.share.answer(other, self.catalogue.saved(), &zones),
        };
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
