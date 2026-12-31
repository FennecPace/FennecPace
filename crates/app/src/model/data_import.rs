//! Applying an imported data file: when it is refused, and what it replaces.

use super::text::counted;
use super::types::Command;
use super::workouts::Catalogue;
use super::{App, Link, data};

impl App {
    /// An import is refused while a treadmill is connected or connecting, or a run is open:
    /// it replaces the caps and the ramp rate the belt controller of that link works with. A
    /// treadmill whose connect failed is neither.
    pub(super) fn import_refused(&self) -> bool {
        self.link != Link::Idle || self.run.is_some()
    }

    /// The driver read and checked a data file (picked, chosen or fetched), or says why
    /// there is none: the confirmation opens, unless an import is refused by now.
    pub(super) fn import_ready(&mut self, preview: Result<data::Preview, String>) {
        self.data.ready(preview);
        if self.import_refused() {
            // Connected while the file was read: let it go.
            if self.data.cancel() {
                self.out.push(Command::ForgetImport);
            }
            self.data.refuse(data::REFUSED);
        }
    }

    /// A confirmed import was applied by the driver: its runs are stored. The settings and
    /// workouts are replaced, the saved devices merged, and all three stored.
    pub(super) fn imported(&mut self, result: Result<Box<crate::backup::Imported>, String>) {
        if !self.data.applying() {
            return;
        }
        let imported = match result {
            Ok(imported) => *imported,
            Err(why) => {
                self.data.imported(Err(why));
                return;
            }
        };
        // Repaired again as every settings value that enters the model (see `App::new`); the
        // belt controller is rebuilt from them, as after a settings change with no link.
        // The agreement to the safety notice belongs to this device: the file's is ignored.
        let voice_was_on = self.voice_on();
        let agreed = self.settings.safety_notice;
        let sensor = self.settings.hr_sensor.clone();
        let pin_app = self.settings.pin_app;
        let gentle_stop_speed = self.settings.gentle_stop_speed;
        let incline_step = self.settings.incline_step;
        let zwo = (
            self.settings.zwo_workouts,
            self.settings.zwo_race,
            self.settings.zwo_paces.clone(),
        );
        let map_pictures = self.settings.map_pictures;
        let partial = imported.scope == crate::backup::Scope::SettingsAndWorkouts;
        self.settings = imported.settings.sanitized();
        self.settings.safety_notice = agreed;
        if partial {
            // The phone transfer's codes: this device's heart-rate sensor, its choice to pin
            // the app, its gentle stop speed, its incline step, its `.zwo` settings and its choice
            // to load maps stay, and its saved devices and runs are not touched at all.
            self.settings.hr_sensor = sensor;
            self.settings.pin_app = pin_app;
            self.settings.gentle_stop_speed = gentle_stop_speed;
            self.settings.incline_step = incline_step;
            self.settings.map_pictures = map_pictures;
            (
                self.settings.zwo_workouts,
                self.settings.zwo_race,
                self.settings.zwo_paces,
            ) = zwo;
        }
        self.settings_replaced(voice_was_on);
        self.follow_voice();
        self.set_check_updates(self.settings.check_updates);
        self.catalogue = Catalogue::new().with_saved(imported.workouts);
        self.sync_recheck();
        self.sync_zones();
        self.save_workouts();
        if partial {
            self.data.imported(Ok(format!(
                "Imported the settings and {}. Runs and saved devices were not changed. Your \
                 previous settings were kept as a backup file.",
                counted(self.catalogue.saved().len(), "workout", "workouts")
            )));
            return;
        }
        // The run list comes anew from the store, which no longer keeps the last deleted run.
        self.history.dismiss_undo();
        let merged = crate::backup::merge_devices(self.saved.list(), &imported.devices);
        self.saved = merged;
        self.save_devices();
        let mut text = format!(
            "Imported {}. {} new {} added.",
            crate::backup::counts(
                self.catalogue.saved().len(),
                imported.devices.len(),
                imported.runs_in_file
            ),
            imported.runs_added,
            if imported.runs_added == 1 {
                "run"
            } else {
                "runs"
            }
        );
        if imported.runs_failed > 0 {
            text.push_str(&format!(" {} could not be stored.", imported.runs_failed));
        }
        text.push_str(" Your previous settings were kept as a backup file.");
        self.data.imported(Ok(text));
    }
}
