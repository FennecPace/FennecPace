//! Troubleshooting: the switch "Record session logs" and "Export debug info".
//!
//! The debug export is one zip for a tester to send: the session logs on disk, the last check
//! report and `info.json`. The model only writes `info.json` ([`App::debug_info`]) and asks
//! the driver for the rest; it never reads a log.
//!
//! `info.json` holds no Bluetooth address and no device id: the stored heart-rate sensor is
//! reduced to "one is stored", and of the saved devices only the kind, the name and what the
//! app learned about the machine are written.

use std::time::Duration;

use fennecpace_core::features::Feature;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::engine::{FinishReason, Phase as EnginePhase};
use fennecpace_scan::runlog::{DeviceInfo, DeviceKind, Record, scrub};
use serde_json::{Value, json};

use super::types::{Command, DeviceId, FoundKind, Units};
use super::view::{LogStatus, Support, TroubleshootingView};
use super::{App, Link, journal};

/// Value of `format` in `info.json`.
pub const INFO_FORMAT: &str = "fennecpace-debug-info";

/// Version of `info.json`.
pub const INFO_VERSION: u32 = 1;

/// Where "Export debug info" stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DebugExport {
    /// Not asked for, or the message was replaced by a new export.
    #[default]
    No,
    /// The driver is building the zip.
    Writing,
    /// Written: where it went.
    Done(String),
    /// Not written: why. The button works again.
    Failed(String),
}

impl DebugExport {
    /// The driver wrote the zip, or could not. Ignored unless an export is under way.
    pub fn finished(&mut self, result: Result<String, String>) {
        if *self == Self::Writing {
            *self = match result {
                Ok(message) => Self::Done(message),
                Err(reason) => Self::Failed(scrub(&reason)),
            };
        }
    }

    /// The user cancelled the "Save as" dialog: nothing was written, nothing to show.
    pub fn cancelled(&mut self) {
        if *self == Self::Writing {
            *self = Self::No;
        }
    }
}

impl App {
    /// Whether session logs are recorded: the feature `run-log` is on (stored or by the
    /// environment) and the user's "Session log" switch is on. The driver's log tap follows
    /// this.
    #[must_use]
    pub fn recording(&self) -> bool {
        self.settings.record_logs && self.feature(Feature::RunLog)
    }

    /// The notes for the session log since the last call, oldest first. Empty while nothing
    /// is recorded.
    pub fn take_notes(&mut self) -> Vec<Record> {
        self.journal.take()
    }

    /// The one switch "Session log" (under Developer): the stored flag and the recording
    /// choice move together, so one switch shows and sets both. With the environment
    /// override `run-log` the flag stays on for the session; the choice still governs.
    pub(super) fn set_record_logs(&mut self, on: bool) {
        self.change_settings(|s| {
            s.record_logs = on;
            let _known = s.set_feature(Feature::RunLog.key(), on);
        });
    }

    /// Writes the debug zip. Always offered: without a session log it still holds the
    /// settings and the last treadmill check.
    pub(super) fn export_debug(&mut self) {
        if self.debug_export == DebugExport::Writing {
            return;
        }
        let stamp =
            fennecpace_scan::time::utc(std::time::UNIX_EPOCH + Duration::from_millis(self.now.0))
                .compact;
        let check_report = self
            .check
            .report_json()
            .or_else(|| self.last_check_report.clone());
        self.debug_export = DebugExport::Writing;
        self.out.push(Command::ExportDebug {
            file_name: format!("fennecpace-debug-{stamp}.zip"),
            info: self.debug_info(),
            check_report,
        });
    }

    /// Keeps the report of the open check, if it has a result, for a later debug export.
    pub(super) fn keep_check_report(&mut self) {
        if let Some(report) = self.check.report_json() {
            self.last_check_report = Some(report);
        }
    }

    /// A treadmill as the session log names it: kind and name, never its id.
    pub(super) fn device_note(&self, device: &DeviceId) -> DeviceInfo {
        match device {
            DeviceId::Simulator => DeviceInfo {
                kind: DeviceKind::Treadmill,
                name: Some("Simulated treadmill".to_owned()),
                simulated: true,
            },
            DeviceId::Ble(id) => DeviceInfo {
                kind: DeviceKind::Treadmill,
                name: self.device_name(id),
                simulated: false,
            },
        }
    }

    /// The text of `info.json`. See the [module documentation](self) for what is left out.
    #[must_use]
    pub fn debug_info(&self) -> String {
        let mut settings = serde_json::to_value(&self.settings).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut settings {
            // The key is a platform device id.
            map.remove("hr-sensor");
            map.insert(
                "hr-sensor-stored".to_owned(),
                Value::Bool(self.settings.hr_sensor.is_some()),
            );
        }
        let support = |s: Support| match s {
            Support::Unknown => "unknown",
            Support::Yes => "yes",
            Support::No => "no",
        };
        let devices: Vec<Value> = self
            .saved
            .list()
            .iter()
            .map(|d| {
                let m = &d.learned.machine;
                json!({
                    "kind": match d.kind {
                        FoundKind::Treadmill => "treadmill",
                        FoundKind::HeartRateSensor => "heart-rate-sensor",
                    },
                    "name": scrub(&d.name),
                    "machine": m.known.then(|| json!({
                        "data": support(m.data),
                        "speed-target": support(m.speed_target),
                        "incline-target": support(m.incline_target),
                        "start-stop": support(m.start_stop),
                        "status-events": support(m.status_events),
                        "speed-min-centi-kmh": m.speed_min,
                        "speed-max-centi-kmh": m.speed_max,
                        "speed-step-centi-kmh": m.speed_step,
                        "incline-min-deci-percent": m.incline_min,
                        "incline-max-deci-percent": m.incline_max,
                        "incline-step-deci-percent": m.incline_step,
                        "firmware": scrub(&m.firmware),
                    })),
                    "control-granted": d.learned.control,
                    "incline-offset-deci-percent": d.learned.incline_offset,
                    "body-sensor-location": d.learned.location,
                })
            })
            .collect();
        let info = json!({
            "format": INFO_FORMAT,
            "version": INFO_VERSION,
            "app": "fennecpace",
            "app-version": crate::update::build_version(),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "created-unix-ms": self.now.0,
            "features-on": Feature::ALL
                .iter()
                .filter(|f| self.feature(**f))
                .map(|f| f.key())
                .collect::<Vec<_>>(),
            "recording": self.recording(),
            "settings": settings,
            "saved-devices": devices,
            "treadmill-link": match self.link {
                Link::Idle => "idle",
                Link::Connecting { .. } => "connecting",
                Link::Up => "up",
                Link::Lost { .. } => "lost",
            },
            "treadmill": self.device.as_ref().map(|d| {
                let note = self.device_note(d);
                json!({ "name": note.name.as_deref().map(scrub), "simulated": note.simulated })
            }),
        });
        let mut text = serde_json::to_string_pretty(&info).unwrap_or_default();
        text.push('\n');
        text
    }

    pub(super) fn troubleshooting_view(&self) -> TroubleshootingView {
        let enabled = self.feature(Feature::RunLog);
        let (exporting, export_ok, export_message) = match &self.debug_export {
            DebugExport::No => (false, false, String::new()),
            DebugExport::Writing => (true, false, String::new()),
            DebugExport::Done(message) => (false, true, message.clone()),
            DebugExport::Failed(reason) => (
                false,
                false,
                format!("The debug info could not be written: {reason}"),
            ),
        };
        TroubleshootingView {
            enabled,
            recording: self.recording(),
            // The driver knows whether the log is being written; it sets this.
            status: LogStatus::Off,
            exporting,
            export_ok,
            export_message,
        }
    }
}

impl App {
    /// The facts the journal looks at after an input. Reads only.
    pub(super) fn journal_facts(&self) -> journal::Facts<'_> {
        use fennecpace_scan::runlog::RunKind;
        let link_ok = self.link_ok();
        let run = self.run.as_ref().map(|run| journal::RunFacts {
            kind: if self.check.is_testing() {
                RunKind::Check
            } else if run.workout.is_some() {
                RunKind::Workout
            } else {
                RunKind::Free
            },
            workout: run
                .workout
                .as_ref()
                .map(|w| (w.workout.name.as_str(), &w.engine)),
            confirmed: run.workout.as_ref().is_none_or(|w| w.confirmed),
            stopping: run.stopping,
            completed: run.workout.as_ref().is_some_and(|w| {
                w.engine.phase() == EnginePhase::Finished(FinishReason::Completed)
            }),
        });
        let phase = match &self.run {
            None => "idle",
            Some(run) if run.stopping => "stopping",
            Some(run) if run.workout.as_ref().is_some_and(|w| !w.confirmed) => "start_sheet",
            Some(_) if !link_ok => "link_lost",
            Some(run) if run.held_by_user => "paused",
            Some(run) if run.timers_running => "running",
            Some(_) => "waiting",
        };
        let machine = self.belt.machine();
        journal::Facts {
            gate: self.belt.gate(),
            stop: self.belt.stop_state(),
            stop_expired: self.belt.stop_expired(),
            link_up: self.link == Link::Up,
            link_ok,
            lost: match self.link {
                Link::Lost { retry_in, attempt } => Some((attempt, retry_in)),
                Link::Idle | Link::Connecting { .. } | Link::Up => None,
            },
            cap_speed: self.settings.cap_speed,
            cap_incline: self.settings.cap_incline,
            ramp_rate: self.live_ramp_rate(),
            gentle_stop: if self.settings.gentle_stop {
                self.settings.gentle_stop_speed
            } else {
                0
            },
            imperial: self.settings.units == Units::Imperial,
            flags: Feature::ALL
                .iter()
                .enumerate()
                .filter(|(_, f)| self.feature(**f))
                .fold(0, |mask, (i, _)| mask | (1 << i)),
            capabilities: self.capabilities,
            mode: self.belt.mode(),
            control: self.belt.control(),
            run,
            speed: machine.measured_speed().map(Speed::centi_kmh),
            incline: machine.measured_incline().map(Incline::deci_percent),
            heart_rate: self.heart_rate(),
            // Through the one place that names the source, not a further read of the sensor.
            heart_rate_from_sensor: self
                .heart_rate_source()
                .is_some_and(|source| source != "treadmill"),
            phase,
            timers_running: self.run.as_ref().is_some_and(|run| run.timers_running),
        }
    }
}
