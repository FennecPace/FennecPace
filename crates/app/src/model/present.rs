//! Builds the [`View`] from the model's state. Pure reads; nothing here changes the model.

use std::time::Duration;

use fennecpace_core::control::belt::StopState;
use fennecpace_core::cues::SpeedNote as CueNote;
use fennecpace_core::features::{Feature, Stage};
use fennecpace_core::safety::link::GateState;
use fennecpace_core::workout::engine::{Phase as EnginePhase, Remaining};
use fennecpace_core::workout::model::StepEnd;
use fennecpace_ftms::codec::feature::TargetSettingFeatures;
use fennecpace_ftms::codec::treadmill_data::SINT16_NOT_AVAILABLE;
use fennecpace_ftms::session::{
    CommandOutcome, ControlState, GattFailure, NoControl, SessionState,
};

use super::editor::{self, RowContext};
use super::saved::{self, LOOKING};
use super::sensor::{SIM_SENSOR_KEY, SensorId, location_word};
use super::settings::RampPreset;
use super::toasts::Axis;
use super::types::FoundKind;
use super::view::{
    self, Capabilities, CloseAsk, CloseConfirm, ConnectionView, ConsoleOverride, ControlResult,
    Device, DeviceKind, DeviceStatus, FeatureFlag, LinkLost, LinkState, NoticesView, PendingWrite,
    QuickButton, ReconnectConfirm, RunMode, RunPhase, RunStep, RunView, SettingsView,
    SimConsoleView, SpeedNote, StartConfirm, StepState, Support, TargetKind, Targets, Telemetry,
    View, WorkoutProgress, WorkoutsView, int, secs,
};
use super::workouts::{self, MAX_STEPS, figures, target_speed};
use super::{App, Closing, DATA_STALE_AFTER, DeviceId, Link, RunState, WorkoutRun};

/// Quick speed buttons, 0.01 km/h, with their labels.
const QUICK_SPEEDS: [(u16, &str); 7] = [
    (400, "walk"),
    (600, "brisk"),
    (800, "easy"),
    (1000, "steady"),
    (1200, "tempo"),
    (1400, "fast"),
    (1600, "hard"),
];

/// Quick incline buttons, 0.1 %.
const QUICK_INCLINES: [i16; 8] = [0, 10, 20, 30, 50, 80, 100, 120];

impl App {
    /// The view-state for the Slint globals.
    #[must_use]
    pub fn view(&self) -> View {
        View {
            connection: self.connection_view(),
            run: self.run_view(),
            notices: self.notices_view(),
            workouts: self.workouts_view(),
            history: self.history.view(
                self.feature(Feature::HeartRateZones)
                    .then_some(&self.settings.hr_zones),
            ),
            settings: self.settings_view(),
            sim: self.sim_view(),
            check: self
                .check
                .view(self.feature(Feature::MachineCheck), self.settings.units),
            nav: self.nav,
            quit: self.close_outcome().is_some(),
            troubleshooting: self.troubleshooting_view(),
            data: self.data.view(),
        }
    }

    fn link_state(&self) -> LinkState {
        match self.link {
            Link::Idle => LinkState::Disconnected,
            Link::Connecting { attempt: 0 } => LinkState::Connecting,
            Link::Connecting { .. } | Link::Lost { .. } => LinkState::Lost,
            Link::Up => match self.belt.session_state() {
                SessionState::Idle | SessionState::Connecting => LinkState::Connecting,
                SessionState::Failed(_) => LinkState::Disconnected,
                SessionState::Ready => match self.belt.control() {
                    ControlState::Granted => LinkState::InControl,
                    ControlState::Denied(_) => LinkState::Connected,
                },
            },
        }
    }

    fn device_status(&self, device: &DeviceId) -> DeviceStatus {
        if self.device.as_ref() == Some(device) {
            match self.link_state() {
                LinkState::Connecting | LinkState::Lost => return DeviceStatus::Connecting,
                LinkState::Connected => return DeviceStatus::Connected,
                LinkState::InControl => return DeviceStatus::InControl,
                LinkState::Disconnected => {}
            }
        }
        if self.failed.as_ref() == Some(device) {
            DeviceStatus::Failed
        } else {
            DeviceStatus::Available
        }
    }

    fn connection_view(&self) -> ConnectionView {
        let (control_result, control_detail) = self.control_view();
        ConnectionView {
            scan_state: if self.scanning {
                view::ScanState::Scanning
            } else {
                view::ScanState::Idle
            },
            scan_message: self.scan_message.clone(),
            devices: self
                .bluetooth_cards(FoundKind::Treadmill)
                .into_iter()
                .chain(self.sensor_devices())
                .collect(),
            hr_sensors_enabled: self.feature(Feature::HeartRateSensor),
            simulator_enabled: self.feature(Feature::SimulatedTreadmill),
            simulator_status: self.device_status(&DeviceId::Simulator),
            link: self.link_state(),
            treadmill_name: match &self.device {
                None => String::new(),
                Some(DeviceId::Simulator) => "Simulated treadmill".to_owned(),
                Some(DeviceId::Ble(id)) => self
                    .found
                    .iter()
                    .find(|f| &f.id == id)
                    .and_then(|f| f.name.clone())
                    .or_else(|| {
                        self.saved
                            .get(id)
                            .map(|d| d.name.clone())
                            .filter(|n| !n.is_empty())
                    })
                    .unwrap_or_else(|| "Treadmill".to_owned()),
            },
            heart_rate: self.heart_rate().map_or(0, i32::from),
            heart_rate_source: self.heart_rate_source().unwrap_or_default().to_owned(),
            heart_rate_detail: self.heart_rate_detail(),
            capabilities: self.capabilities_view(),
            last_machine: self
                .saved
                .last_machine()
                .map(|d| d.learned.machine.clone())
                .unwrap_or_default(),
            last_machine_note: self
                .saved
                .last_machine()
                .map(saved::last_machine_note)
                .unwrap_or_default(),
            control_result,
            control_detail,
        }
    }

    /// The heart-rate sensor cards: the scan's sensors, the simulated one while the simulator
    /// is on, and the connected one even when the last scan no longer lists it. None while the
    /// feature `heart-rate-sensor` is off.
    fn sensor_devices(&self) -> Vec<Device> {
        if !self.feature(Feature::HeartRateSensor) {
            return Vec::new();
        }
        let mut list = self.bluetooth_cards(FoundKind::HeartRateSensor);
        if let Some(SensorId::Ble(id)) = self.sensor.wanted()
            && !list.iter().any(|d| &d.id == id)
        {
            list.push(Device {
                id: id.clone(),
                name: self.sensor.name().to_owned(),
                detail: "Heart rate".to_owned(),
                kind: DeviceKind::HeartRate,
                status: self.sensor.status(&SensorId::Ble(id.clone())),
                simulated: false,
                saved: false,
            });
        }
        if self.feature(Feature::SimulatedTreadmill) {
            list.push(Device {
                id: SIM_SENSOR_KEY.to_owned(),
                name: "Simulated sensor".to_owned(),
                detail: "Stands in for a chest strap.".to_owned(),
                kind: DeviceKind::HeartRate,
                status: self.sensor.status(&SensorId::Simulator),
                simulated: true,
                saved: false,
            });
        }
        list
    }

    /// The Bluetooth cards of one kind: the saved devices first (most recently used first),
    /// then what the scan found that is not saved. A saved device the scan found too is one
    /// card, with the scan's live data.
    fn bluetooth_cards(&self, kind: FoundKind) -> Vec<Device> {
        let saved = self.saved.list().iter().filter_map(|d| {
            let (id, of_kind) = self
                .resolve(d)
                .map_or((d.id.as_str(), d.kind), |f| (f.id.as_str(), f.kind));
            (of_kind == kind).then_some(id)
        });
        let scanned = self
            .found
            .iter()
            .filter(|f| f.kind == kind && self.saved_for(&f.id).is_none())
            .map(|f| f.id.as_str());
        saved
            .chain(scanned)
            .map(|id| self.bluetooth_card(id, kind))
            .collect()
    }

    fn bluetooth_card(&self, id: &str, kind: FoundKind) -> Device {
        let found = self.found.iter().find(|f| f.id == id);
        let saved = self.saved_for(id);
        let (status, note, base, unnamed, view_kind) = match kind {
            FoundKind::Treadmill => (
                self.device_status(&DeviceId::Ble(id.to_owned())),
                &self.treadmill_note,
                "FTMS",
                "Unnamed treadmill",
                DeviceKind::Treadmill,
            ),
            FoundKind::HeartRateSensor => (
                self.sensor.status(&SensorId::Ble(id.to_owned())),
                &self.sensor_note,
                "Heart rate",
                "Heart-rate sensor",
                DeviceKind::HeartRate,
            ),
        };
        let name = found
            .and_then(|f| f.name.clone())
            .or_else(|| saved.map(|d| d.name.clone()).filter(|n| !n.is_empty()))
            .unwrap_or_else(|| unnamed.to_owned());
        let live = found.map(|f| {
            f.rssi
                .map_or_else(|| base.to_owned(), |rssi| format!("{base} · {rssi} dBm"))
        });
        let detail = match note {
            Some((key, why)) if status == DeviceStatus::Failed && key == id => sentence(why),
            _ if status == DeviceStatus::Connecting && found.is_none() => LOOKING.to_owned(),
            _ => match (saved, live) {
                (Some(_), Some(live)) => format!("Saved · {live}"),
                (Some(d), None) => {
                    let used = saved::last_used(d.last_used, self.now);
                    match d.learned.location {
                        Some(raw) if kind == FoundKind::HeartRateSensor => format!(
                            "Saved · {} · {used}",
                            location_word(
                                fennecpace_ftms::codec::heart_rate::BodySensorLocation::decode(&[
                                    raw
                                ])
                                .ok()
                            )
                        ),
                        _ => format!("Saved · {used}"),
                    }
                }
                (None, Some(live)) => live,
                (None, None) => base.to_owned(),
            },
        };
        Device {
            id: id.to_owned(),
            name,
            detail,
            kind: view_kind,
            status,
            simulated: false,
            saved: saved.is_some(),
        }
    }

    /// One line on where the heart rate comes from, for the Devices details.
    fn heart_rate_detail(&self) -> String {
        let sensor = self.sensor.detail();
        match (self.heart_rate_source(), sensor.is_empty()) {
            (Some("treadmill"), true) => "From the treadmill.".to_owned(),
            (Some("treadmill"), false) => format!("{sensor}. Showing the treadmill's value."),
            (Some(_), _) => format!("{sensor}."),
            (None, true) => {
                "No heart rate. Connect a sensor, or wear the treadmill's strap.".to_owned()
            }
            (None, false) => format!("{sensor}."),
        }
    }

    /// What the linked machine reports. Not known without a link: after a disconnect the
    /// page shows the saved treadmill's facts, marked as from the last connection, instead.
    pub(super) fn capabilities_view(&self) -> Capabilities {
        let Some(caps) = self
            .capabilities
            .as_ref()
            .filter(|_| self.link != Link::Idle)
        else {
            return Capabilities::default();
        };
        let target = |bit| match caps.feature {
            None => Support::Unknown,
            Some(feature) if feature.target_setting.contains(bit) => Support::Yes,
            Some(_) => Support::No,
        };
        let (speed_min, speed_max, speed_step) = self.speed_range().map_or((0, 0, 0), |r| {
            (int(r.minimum()), int(r.maximum()), int(r.increment()))
        });
        let (incline_min, incline_max, incline_step) =
            self.incline_range().map_or((0, 0, 0), |r| {
                (int(r.minimum()), int(r.maximum()), int(r.increment()))
            });
        Capabilities {
            known: true,
            data: Support::Yes,
            speed_target: target(TargetSettingFeatures::SPEED),
            incline_target: target(TargetSettingFeatures::INCLINATION),
            start_stop: if caps.control_point {
                self.start_stop
            } else {
                Support::No
            },
            status_events: if caps.status {
                Support::Yes
            } else {
                Support::No
            },
            speed_min,
            speed_max,
            speed_step,
            incline_min,
            incline_max,
            incline_step,
            firmware: String::new(),
        }
    }

    fn control_view(&self) -> (ControlResult, String) {
        match self.link_state() {
            LinkState::Disconnected => return (ControlResult::NotRequested, String::new()),
            LinkState::Connecting | LinkState::Lost => {
                return (
                    ControlResult::Pending,
                    "waiting for the treadmill…".to_owned(),
                );
            }
            LinkState::Connected | LinkState::InControl => {}
        }
        match self.belt.control() {
            ControlState::Granted => (ControlResult::Granted, "granted".to_owned()),
            ControlState::Denied(reason) => match reason {
                NoControl::Refused(CommandOutcome::Timeout) => (
                    ControlResult::TimedOut,
                    "no answer to Request Control".to_owned(),
                ),
                NoControl::Refused(_) => (
                    ControlResult::Refused,
                    "the treadmill refused control".to_owned(),
                ),
                NoControl::PermissionLost => (
                    ControlResult::Refused,
                    "the treadmill took control back".to_owned(),
                ),
                NoControl::MachineReset | NoControl::ClientReset => {
                    (ControlResult::Refused, "the treadmill was reset".to_owned())
                }
                NoControl::ControlPointAbsent => (
                    ControlResult::NotRequested,
                    "no control point: data only".to_owned(),
                ),
                NoControl::IndicationsUnavailable(failure) => (
                    ControlResult::NotRequested,
                    format!("control point unusable ({})", gatt_failure(failure)),
                ),
                NoControl::StatusUnavailable(failure) => (
                    ControlResult::NotRequested,
                    format!("status events unusable ({})", gatt_failure(failure)),
                ),
                NoControl::NotConnected => (ControlResult::NotRequested, String::new()),
            },
        }
    }

    /// Highest writable speed for the quick buttons: the cap, or the machine maximum if lower.
    fn speed_ceiling(&self) -> u16 {
        let cap = self.settings.cap_speed;
        self.speed_range().map_or(cap, |r| cap.min(r.maximum()))
    }

    /// Highest writable incline for the quick buttons: the cap, or the machine maximum if lower.
    fn incline_ceiling(&self) -> i16 {
        let cap = self.settings.cap_incline;
        self.incline_range().map_or(cap, |r| cap.min(r.maximum()))
    }

    fn telemetry(&self, run: &RunState) -> Telemetry {
        let data = self.last_data.as_ref();
        let summary = run.recorder.summary();
        let laps = run.recorder.laps();
        let lap_distance: u32 = laps.iter().map(|l| l.distance.metres()).sum();
        let lap_time: Duration = laps.iter().map(|l| l.time).sum();
        let live = self.link == Link::Up
            && self.belt.session_state() == SessionState::Ready
            && self.since_data.is_some_and(|age| age <= DATA_STALE_AFTER);
        Telemetry {
            live,
            data_age_s: self.since_data.map_or(0, secs),
            speed: int(data.and_then(|d| d.instantaneous_speed).unwrap_or(0)),
            incline: int(data
                .and_then(|d| d.inclination)
                .map(|i| i.inclination)
                .filter(|&i| i != SINT16_NOT_AVAILABLE)
                .unwrap_or(0)),
            distance_m: int(summary.distance.metres()),
            elapsed_s: secs(summary.active_time),
            heart_rate: self.heart_rate().map_or(0, i32::from),
            hr_zone: self.hr_zone().map_or(0, int),
            kcal: int(data.and_then(|d| d.energy).map_or(0, |e| e.total)),
            climb_m: int(data
                .and_then(|d| d.elevation_gain)
                .map_or(0, |e| e.positive / 10)),
            lap_number: int(laps.len()).saturating_add(1),
            lap_distance_m: int(summary.distance.metres().saturating_sub(lap_distance)),
            lap_elapsed_s: secs(summary.active_time.saturating_sub(lap_time)),
        }
    }

    fn targets_view(&self) -> Targets {
        let t = &self.targets;
        let speed_pending = t.speed_goal.is_some() && t.speed_goal != t.speed;
        let incline_pending = t.incline_goal.is_some() && t.incline_goal != t.incline;
        Targets {
            speed: t.speed.map_or(0, |s| int(s.centi_kmh())),
            speed_accepted: t.speed.is_some(),
            incline: t.incline.map_or(0, |i| int(i.deci_percent())),
            incline_accepted: t.incline.is_some(),
            speed_pending,
            speed_requested: t.speed_goal.map_or(0, |s| int(s.centi_kmh())),
            incline_pending,
            incline_requested: t.incline_goal.map_or(0, |i| int(i.deci_percent())),
        }
    }

    fn run_view(&self) -> RunView {
        let speed_ceiling = self.speed_ceiling();
        let incline_ceiling = self.incline_ceiling();
        let mut view = RunView {
            speed_writable: self.belt.speed_bounds().is_ok(),
            incline_writable: self.belt.incline_bounds().is_ok(),
            quick_speeds: QUICK_SPEEDS
                .iter()
                .map(|&(value, label)| QuickButton {
                    value: int(value),
                    label: label.to_owned(),
                    locked: value > speed_ceiling,
                })
                .collect(),
            quick_inclines: QUICK_INCLINES
                .iter()
                .map(|&value| QuickButton {
                    value: int(value),
                    label: String::new(),
                    locked: value > incline_ceiling,
                })
                .collect(),
            targets: self.targets_view(),
            ramp_rate: int(self.live_ramp_rate()),
            ..RunView::default()
        };
        let Some(run) = &self.run else {
            return view;
        };
        view.mode = if run.workout.is_some() {
            RunMode::Workout
        } else {
            RunMode::Free
        };
        view.phase = if run.held_by_user {
            RunPhase::Paused
        } else if self.belt.machine().belt_running() || run.stopping {
            RunPhase::Running
        } else {
            RunPhase::WaitingForBelt
        };
        view.telemetry = self.telemetry(run);
        view.stop_latched = self.belt.stop_state() == StopState::Latched;
        let samples = run.recorder.samples();
        view.laps = run
            .recorder
            .laps()
            .iter()
            .map(|lap| super::history::lap(lap, samples))
            .collect();
        view.lap_flash = run.flash.clone();
        view.chart = run.chart.points().to_vec();
        view.chart_has_hr = run.chart.has_heart_rate();
        view.chart_markers = run.chart.markers();
        let cues = run.cues.display();
        view.countdown = cues.countdown.map_or(0, i32::from);
        view.speed_note = match cues.speed_note {
            CueNote::None => SpeedNote::None,
            CueNote::SpeedingUp => SpeedNote::SpeedingUp,
            CueNote::AtSpeed => SpeedNote::AtSpeed,
        };
        if let Some(w) = &run.workout {
            view.workout = self.progress(w);
            view.steps = self.steps(w);
        }
        view
    }

    fn progress(&self, w: &WorkoutRun) -> WorkoutProgress {
        let snapshot = w.engine.snapshot();
        let increment = self.speed_increment();
        let timed_plan = figures(w.engine.plan(), snapshot.today_offset, increment)
            .duration
            .is_some();
        let (remaining_s, total_s, remaining_m, total_m) = match snapshot.step_remaining {
            Remaining::Time(left) => (
                secs(left),
                secs(left.saturating_add(snapshot.step_elapsed)),
                0,
                0,
            ),
            Remaining::Distance(left) => {
                let total = snapshot.current.map_or(0, |info| match info.end {
                    StepEnd::Distance(d) => d.metres(),
                    StepEnd::Time(_) | StepEnd::Open => 0,
                });
                (0, 0, int(left.metres()), int(total))
            }
            Remaining::Open => (0, 0, 0, 0),
        };
        WorkoutProgress {
            name: w.workout.name.clone(),
            step_index: snapshot
                .current
                .map_or(int(snapshot.steps_done), |info| int(info.index)),
            step_count: int(snapshot.total_steps),
            step_end: snapshot
                .current
                .map_or(view::StepEnd::Time, |info| workouts::step_end(info.end)),
            step_remaining_s: remaining_s,
            step_total_s: total_s,
            step_remaining_m: remaining_m,
            step_total_m: total_m,
            total_elapsed_s: secs(snapshot.active_time),
            total_s: if timed_plan {
                secs(
                    snapshot
                        .active_time
                        .saturating_add(snapshot.planned_time_left),
                )
            } else {
                0
            },
            today_offset_s: int(snapshot.today_offset.secs_per_km()),
            timer_paused: snapshot.phase != EnginePhase::Running,
            in_repeat: snapshot.current.is_some_and(|info| info.repeat.is_some()),
            target_overridden: snapshot.speed_overridden || snapshot.incline_overridden,
        }
    }

    fn steps(&self, w: &WorkoutRun) -> Vec<RunStep> {
        let snapshot = w.engine.snapshot();
        let current = snapshot.current.map(|info| info.index);
        let increment = self.speed_increment();
        w.engine
            .plan()
            .steps()
            .take(MAX_STEPS)
            .map(|planned| {
                let index = planned.cursor.index();
                let (duration_s, distance_m) = match planned.step.end {
                    StepEnd::Time(t) => (secs(t), 0),
                    StepEnd::Distance(d) => (0, int(d.metres())),
                    StepEnd::Open => (0, 0),
                };
                RunStep {
                    kind: workouts::step_kind(planned.step.kind),
                    end: workouts::step_end(planned.step.end),
                    duration_s,
                    distance_m,
                    speed: int(target_speed(
                        planned.step.target,
                        snapshot.today_offset,
                        increment,
                    )),
                    incline: planned.step.incline.map_or(0, |i| int(i.deci_percent())),
                    state: match current {
                        Some(c) if index < c => StepState::Done,
                        Some(c) if index == c => StepState::Current,
                        Some(_) => StepState::Upcoming,
                        None => StepState::Done,
                    },
                }
            })
            .collect()
    }

    pub(super) fn measured(&self) -> (i32, i32) {
        let data = self.last_data.as_ref();
        (
            int(data.and_then(|d| d.instantaneous_speed).unwrap_or(0)),
            int(data
                .and_then(|d| d.inclination)
                .map(|i| i.inclination)
                .filter(|&i| i != SINT16_NOT_AVAILABLE)
                .unwrap_or(0)),
        )
    }

    fn notices_view(&self) -> NoticesView {
        // Toasts are shown outside runs too; everything else only during a run.
        let mut notices = NoticesView {
            toasts: self.toasts.view(),
            recent: self.toasts.recent(),
            ..NoticesView::default()
        };
        let Some(run) = &self.run else {
            return notices;
        };
        let (belt_speed, belt_incline) = self.measured();
        if let Some(w) = run.workout.as_ref().filter(|w| !w.confirmed) {
            notices.start_confirm = self.start_confirm(w, belt_speed, belt_incline);
        }
        if let Some(console) = run.console {
            notices.console_override = ConsoleOverride {
                visible: true,
                target: match console.axis {
                    Axis::Speed => TargetKind::Speed,
                    Axis::Incline => TargetKind::Incline,
                },
                console_value: console.console_value,
                plan_value: console.plan_value,
                in_workout: run.workout.is_some(),
            };
        }
        let ready = self.link == Link::Up && self.belt.session_state() == SessionState::Ready;
        notices.link_lost = LinkLost {
            visible: !ready,
            attempt: match self.link {
                Link::Lost { attempt, .. } | Link::Connecting { attempt } => int(attempt),
                Link::Idle | Link::Up => 0,
            },
            data_age_s: self.since_data.map_or(0, secs),
        };
        // Not while the belt is being stopped: a Stop does not wait for the confirmation, and
        // after it there is nothing to resume.
        if ready && self.belt.gate() == GateState::AwaitingConfirmation && !run.stopping {
            notices.reconnect = self.reconnect_view(run, belt_speed, belt_incline);
        }
        notices.close = self.close_view(ready);
        if let Some(notice) = &self.notice {
            notices.command_failure = view::CommandFailure {
                visible: true,
                title: notice.title.clone(),
                message: notice.message.clone(),
            };
        }
        notices
    }

    /// The close sheet, or the notice that the window closes after the stop.
    fn close_view(&self, ready: bool) -> CloseConfirm {
        let (visible, ask) = match self.closing {
            Closing::No | Closing::Done(_) => return CloseConfirm::default(),
            Closing::Stopping { .. } => {
                return CloseConfirm {
                    stopping: true,
                    ..CloseConfirm::default()
                };
            }
            Closing::Asking { .. } if self.belt.can_stop_or_slow() => (true, CloseAsk::StopAndQuit),
            Closing::Asking {
                acknowledged: false,
            } => (true, CloseAsk::NothingSent),
            Closing::Asking { acknowledged: true } | Closing::Interrupted => {
                (true, CloseAsk::QuitAnyway)
            }
        };
        CloseConfirm {
            visible,
            ask,
            link_down: !ready,
            slows_only: self.start_stop == Support::No,
            gentle: self.settings.gentle_stop,
            stopping: false,
        }
    }

    fn start_confirm(&self, w: &WorkoutRun, belt_speed: i32, belt_incline: i32) -> StartConfirm {
        let snapshot = w.engine.snapshot();
        let increment = self.speed_increment();
        let figures = figures(w.engine.plan(), snapshot.today_offset, increment);
        let caps = self.settings.caps();
        let first = snapshot.current;
        StartConfirm {
            visible: true,
            workout_name: w.workout.name.clone(),
            belt_speed,
            belt_incline,
            first_speed: first
                .and_then(|info| info.speed.speed())
                .map_or(0, |s| int(s.centi_kmh())),
            first_incline: first
                .and_then(|info| info.incline)
                .map_or(0, |i| int(i.deci_percent())),
            first_duration_s: first.map_or(0, |info| match info.end {
                StepEnd::Time(t) => secs(t),
                StepEnd::Distance(_) | StepEnd::Open => 0,
            }),
            peak_speed: int(figures.peak_speed),
            peak_incline: int(figures.peak_incline),
            cap_speed: int(caps.max_speed().centi_kmh()),
            cap_incline: int(caps.max_incline().deci_percent()),
            today_offset_s: int(snapshot.today_offset.secs_per_km()),
            over_cap: figures.over(&caps),
        }
    }

    /// The reconnect sheet: exactly what confirming would send (safety rule: no target
    /// writes after a reconnect until the user confirms; show what will be sent).
    fn reconnect_view(
        &self,
        run: &RunState,
        belt_speed: i32,
        belt_incline: i32,
    ) -> ReconnectConfirm {
        let mut sheet = ReconnectConfirm {
            visible: true,
            belt_speed,
            belt_incline,
            ..ReconnectConfirm::default()
        };
        if let Some(offer) = &self.offer {
            if let Some(speed) = offer.speed {
                sheet.writes.push(PendingWrite {
                    target: TargetKind::Speed,
                    from: belt_speed,
                    to: int(speed.target.centi_kmh()),
                });
            }
            if let Some(incline) = offer.incline {
                sheet.writes.push(PendingWrite {
                    target: TargetKind::Incline,
                    from: belt_incline,
                    to: int(incline.target.deci_percent()),
                });
            }
        }
        if let Some(w) = &run.workout {
            let snapshot = w.engine.snapshot();
            if let Some(info) = snapshot.current {
                sheet.step_number = int(info.index).saturating_add(1);
                sheet.step_speed = info.speed.speed().map_or(0, |s| int(s.centi_kmh()));
                sheet.step_incline = info.incline.map_or(0, |i| int(i.deci_percent()));
            }
            if let Remaining::Time(left) = snapshot.step_remaining {
                sheet.step_remaining_s = secs(left);
            }
        }
        sheet
    }

    fn workouts_view(&self) -> WorkoutsView {
        let caps = self.settings.caps();
        let increment = self.speed_increment();
        let catalogue = &self.catalogue;
        let mut view = WorkoutsView {
            workouts: catalogue
                .entries()
                .map(|entry| workouts::summary(entry, &caps, increment))
                .collect(),
            templates_shown: catalogue.templates_shown(),
            // -1: nothing selected (empty list).
            selected_index: if catalogue.selected().is_some() {
                int(catalogue.selected_index())
            } else {
                -1
            },
            name_error: catalogue.name_error().to_owned(),
            paste_error: catalogue.paste_error().to_owned(),
            undo_text: catalogue.undo_text(),
            ..WorkoutsView::default()
        };
        if let Some(entry) = catalogue.selected() {
            let workout = entry.workout;
            let plan = fennecpace_core::workout::plan::Plan::new(workout);
            let figures = figures(
                &plan,
                fennecpace_core::workout::target::TodayOffset::NONE,
                increment,
            );
            let (rows, cap_message) = editor::rows(
                workout,
                catalogue.edit_error(),
                RowContext {
                    units: self.settings.units,
                    increment,
                    caps,
                },
            );
            let any_over = rows.iter().any(|r| r.over_cap);
            view.selected_builtin = entry.builtin;
            view.selected_name.clone_from(&workout.name);
            view.selected_duration_s = figures.duration.map_or(0, secs);
            view.selected_distance_m = figures.distance_m.map_or(0, int);
            view.selected_peak_speed = int(figures.peak_speed);
            view.selected_within_limits = !figures.over(&caps);
            view.can_start = workout.validate().is_ok() && !any_over;
            view.cap_message = cap_message;
            view.shorthand = workouts::shorthand(workout);
            view.editor_rows = rows;
        }
        view
    }

    fn settings_view(&self) -> SettingsView {
        let s = &self.settings;
        SettingsView {
            units: s.units,
            auto_lap: s.auto_lap,
            auto_lap_custom_m: int(s.auto_lap_custom_m),
            lap_sound: s.lap_sound,
            auto_lap_in_workouts: s.auto_lap_in_workouts,
            countdown_beeps: s.countdown_beeps,
            sounds: s.sounds,
            volume: s.volume,
            voice_cues: s.voice_cues,
            keep_screen_on: s.keep_screen_on,
            gentle_stop: s.gentle_stop,
            density: s.density,
            cap_speed: int(s.cap_speed),
            cap_incline: int(s.cap_incline),
            ramp_rate: int(s.ramp_rate),
            ramp_preset: RampPreset::index_of_rate(s.ramp_rate).map_or(-1, int),
            features: Feature::ALL
                .iter()
                .filter(|f| f.stage() != Stage::Stable)
                .map(|&f| FeatureFlag {
                    key: f.key().to_owned(),
                    name: f.name().to_owned(),
                    description: f.description().to_owned(),
                    enabled: self.feature(f),
                })
                .collect(),
            hr_zones_enabled: self.feature(Feature::HeartRateZones),
            hr_max: int(s.hr_zones.max),
            hr_zones: s.hr_zones.view(),
        }
    }

    fn sim_view(&self) -> SimConsoleView {
        let visible = self.device == Some(DeviceId::Simulator) && self.link != Link::Idle;
        let Some(sim) = self.sim.filter(|_| visible) else {
            return SimConsoleView::default();
        };
        let (sensor_contact, sensor_in_range) = self.sim_sensor_faults;
        SimConsoleView {
            visible,
            running: sim.running,
            speed: int(sim.speed),
            target_speed: int(sim.target_speed),
            incline: int(sim.incline),
            safety_key_in: sim.safety_key_in,
            link_dropped: sim.link_blocked,
            sensor_available: self.sensor.wanted() == Some(&SensorId::Simulator),
            sensor_contact,
            sensor_in_range,
        }
    }
}

/// `text` with a capital first letter, for a card line.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn gatt_failure(failure: GattFailure) -> String {
    match failure {
        GattFailure::NotFound => "not found".to_owned(),
        GattFailure::Att(code) => format!("ATT 0x{code:02x}"),
        GattFailure::Disconnected => "disconnected".to_owned(),
        GattFailure::Timeout => "no answer".to_owned(),
        GattFailure::Other => "error".to_owned(),
    }
}
