//! Builds the [`View`] from the model's state. Pure reads; nothing here changes the model.

use std::time::Duration;

use fennecpace_core::control::belt::StopState;
use fennecpace_core::cues::SpeedNote as CueNote;
use fennecpace_core::features::{Feature, Stage};
use fennecpace_core::safety::link::GateState;
use fennecpace_core::units::Incline;
use fennecpace_core::workout::engine::{Phase as EnginePhase, Remaining};
use fennecpace_core::workout::model::StepEnd;
use fennecpace_ftms::codec::feature::TargetSettingFeatures;
use fennecpace_ftms::codec::treadmill_data::SINT16_NOT_AVAILABLE;
use fennecpace_ftms::session::{
    CommandOutcome, ControlState, GattFailure, NoControl, SessionState,
};

/// Experiments for developers only: listed in the collapsed "Developer" section of Settings,
/// not under "Experimental".
const DEVELOPER_FEATURES: [Feature; 2] = [Feature::SimulatedTreadmill, Feature::RunLog];

use super::editor::{self, RowContext};
use super::quick::{self, QuickAxis};
use super::saved::{self, LOOKING};
use super::sensor::{SIM_SENSOR_KEY, SensorId, location_word};
use super::settings::{GENTLE_STOP_SPEED_RANGE, RAMP_RATE_RANGE, RampPreset};
use super::toasts::Axis;
use super::types::{Found, FoundKind};
use super::view::{
    self, Capabilities, CloseAsk, CloseConfirm, ConnectionView, ConsoleOverride, ControlResult,
    Device, DeviceKind, DeviceStatus, FeatureFlag, FinishedView, LinkLost, LinkState, NoticesView,
    PendingWrite, QuickButton, QuickEditView, QuickState, ReconnectConfirm, RunMode, RunPhase,
    RunStep, RunView, SettingsView, SimConsoleView, SpeedNote, StartConfirm, StepState, Support,
    TargetKind, Targets, Telemetry, View, VoiceMessage, WorkoutProgress, WorkoutsView, int, secs,
};
use super::voice::VoiceCategory;
use super::workouts::{self, MAX_STEPS, figures, target_speed};
use super::{App, Closing, DATA_STALE_AFTER, DeviceId, EXACT_SPEED, Link, RunState, WorkoutRun};

impl App {
    /// The view-state for the Slint globals.
    #[must_use]
    pub fn view(&self) -> View {
        View {
            connection: self.connection_view(),
            run: self.run_view(),
            notices: self.notices_view(),
            workouts: self.workouts_view(),
            history: self
                .history
                .view(self.settings.zones_on().then_some(&self.settings.hr_zones)),
            settings: self.settings_view(),
            sim: self.sim_view(),
            check: self
                .check
                .view(self.feature(Feature::MachineCheck), self.settings.units),
            nav: self.nav,
            quit: self.close_outcome().is_some(),
            troubleshooting: self.troubleshooting_view(),
            data: self.data.view(),
            transfer: self.transfer_view(),
            share: self.share_view(),
            update: self.update_view(),
            screen_on: self.screen_on_wanted(),
            safety_notice: self.safety_notice_view(),
        }
    }

    /// The safety notice: up or not, and its text (the third point follows "Check my
    /// treadmill").
    pub(super) fn safety_notice_view(&self) -> view::SafetyNoticeView {
        use super::safety_notice as notice;
        view::SafetyNoticeView {
            shown: self.safety_notice_shown(),
            title: notice::TITLE.to_owned(),
            lead: notice::LEAD.to_owned(),
            points: notice::points(self.feature(Feature::MachineCheck))
                .iter()
                .map(|p| (*p).to_owned())
                .collect(),
            agree: notice::AGREE.to_owned(),
            quit: if cfg!(target_os = "android") {
                String::new()
            } else {
                notice::QUIT.to_owned()
            },
            close: notice::CLOSE.to_owned(),
        }
    }

    pub(super) fn link_state(&self) -> LinkState {
        match self.link {
            Link::Idle => LinkState::Disconnected,
            Link::Connecting { attempt: 0 } | Link::Lost { attempt: 0, .. } => {
                LinkState::Connecting
            }
            Link::Connecting { .. } | Link::Lost { .. } => LinkState::Lost,
            Link::Up => match self.belt.session_state() {
                SessionState::Idle | SessionState::Connecting => LinkState::Connecting,
                SessionState::Failed(_) => LinkState::Disconnected,
                SessionState::Ready if self.belt.may_command() => LinkState::InControl,
                SessionState::Ready => LinkState::Connected,
            },
        }
    }

    fn device_status(&self, device: &DeviceId) -> DeviceStatus {
        if self.device.as_ref() == Some(device) {
            match self.link_state() {
                // During a run the treadmill's reconnect is not the user's to cancel.
                LinkState::Connecting | LinkState::Lost if self.run.is_some() => {
                    return DeviceStatus::Reconnecting;
                }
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
            hr_sensors_enabled: self.settings.heart_rate_sensors,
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
            despite_refusal: self.despite_view(),
            watch: self.watch_view(),
        }
    }

    /// The heart-rate sensor cards: the scan's sensors, the simulated one while the simulator
    /// is on, and the connected one even when the last scan no longer lists it. None while the
    /// setting "Heart-rate sensors" is off.
    fn sensor_devices(&self) -> Vec<Device> {
        if !self.settings.heart_rate_sensors {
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
    /// then what the scan found that is not saved, strongest signal first. A saved device the scan found too is one
    /// card, with the scan's live data.
    fn bluetooth_cards(&self, kind: FoundKind) -> Vec<Device> {
        let saved = self.saved.list().iter().filter_map(|d| {
            let (id, of_kind) = self
                .resolve(d)
                .map_or((d.id.as_str(), d.kind), |f| (f.id.as_str(), f.kind));
            (of_kind == kind).then_some(id)
        });
        let mut scanned: Vec<&Found> = self
            .found
            .iter()
            .filter(|f| f.kind == kind && self.saved_for(&f.id).is_none())
            .collect();
        // The nearest first: in a room full of treadmills it is the one the user stands on.
        // One without a signal strength goes last; equal ones keep the scan's order.
        scanned.sort_by_key(|f| std::cmp::Reverse(f.rssi.unwrap_or(i16::MIN)));
        saved
            .chain(scanned.into_iter().map(|f| f.id.as_str()))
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
            _ if matches!(
                status,
                DeviceStatus::Connecting | DeviceStatus::Reconnecting
            ) && found.is_none() =>
            {
                LOOKING.to_owned()
            }
            _ => match (saved, live) {
                (Some(_), Some(live)) => format!("Saved · {live}"),
                (Some(d), None) => {
                    let used = saved::last_used(d.last_used, self.now, self.utc_offset);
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

    /// Whether commands without control are on offer or in use for the connected treadmill.
    fn despite_view(&self) -> view::DespiteRefusal {
        match self.facts().filter(|_| self.link == Link::Up) {
            Some(facts) if facts.commands_despite_refusal() => view::DespiteRefusal::Allowed,
            Some(facts) if facts.obeys_despite_refusal == Some(true) => {
                view::DespiteRefusal::Offered
            }
            _ => view::DespiteRefusal::No,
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
            ControlState::Assumed => (
                ControlResult::Granted,
                "no answer to Request Control; commands are sent all the same".to_owned(),
            ),
            ControlState::Denied(reason) => match reason {
                NoControl::Refused(CommandOutcome::Timeout) => (
                    ControlResult::TimedOut,
                    "no answer to Request Control".to_owned(),
                ),
                NoControl::Refused(_) if self.belt.commands_despite_refusal() => (
                    ControlResult::Refused,
                    "the treadmill refuses control; commands are sent all the same, as you \
                     allowed"
                        .to_owned(),
                ),
                NoControl::Refused(_)
                    if self
                        .facts()
                        .is_some_and(|facts| facts.needs_running_belt == Some(true)) =>
                {
                    (
                        ControlResult::Refused,
                        "the treadmill gives control only while the belt runs; it is asked again \
                         when you start the belt on the console"
                            .to_owned(),
                    )
                }
                NoControl::Refused(_) | NoControl::NotPermitted => (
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
    pub(super) fn speed_ceiling(&self) -> u16 {
        let cap = self.settings.cap_speed;
        self.speed_range().map_or(cap, |r| cap.min(r.maximum()))
    }

    /// Highest writable incline for the quick buttons: the cap, or the machine maximum if lower.
    pub(super) fn incline_ceiling(&self) -> i16 {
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
            // The stored lists, whatever the editor's flag. The figure is formatted in the
            // user's units by the UI; the word under a speed follows from its value.
            quick_speeds: self
                .settings
                .quick_speeds
                .iter()
                .map(|&value| QuickButton {
                    value: int(value),
                    label: quick::speed_word(i32::from(value)).to_owned(),
                    locked: value > speed_ceiling,
                    state: QuickState::None,
                })
                .collect(),
            quick_inclines: self
                .settings
                .quick_inclines
                .iter()
                .map(|&value| QuickButton {
                    value: int(value),
                    label: String::new(),
                    locked: value > incline_ceiling,
                    state: QuickState::None,
                })
                .collect(),
            targets: self.targets_view(),
            ramp_rate: int(self.live_ramp_rate()),
            ..RunView::default()
        };
        let Some(run) = &self.run else {
            if let Some(finished) = &self.finished
                && let Some(detail) = self.history.detail_of(
                    finished.id,
                    self.settings.zones_on().then_some(&self.settings.hr_zones),
                )
            {
                view.finished = FinishedView {
                    visible: true,
                    workout: finished.plan.is_some(),
                    belt_may_move: finished.belt_may_move,
                    detail,
                    plan: finished
                        .plan
                        .as_ref()
                        .map(|p| p.bars.clone())
                        .unwrap_or_default(),
                    plan_peak: finished.plan.as_ref().map_or(0, |p| p.peak),
                    plan_note: finished.plan.as_ref().map_or_else(String::new, |p| {
                        if p.completed {
                            format!("all {} steps done", p.steps)
                        } else {
                            // The step a Stop cut short counts as ended in the engine.
                            format!("stopped in step {} of {}", p.steps_done.max(1), p.steps)
                        }
                    }),
                };
            }
            return view;
        };
        view.mode = if run.workout.is_some() {
            RunMode::Workout
        } else {
            RunMode::Free
        };
        view.phase = if run.held_by_user {
            RunPhase::Paused
        } else if self.belt.machine().belt_running() || run.stopping || run.riding {
            RunPhase::Running
        } else {
            RunPhase::WaitingForBelt
        };
        view.telemetry = self.telemetry(run);
        self.mark_quick_targets(run, &mut view);
        view.stop_latched = self.belt.stop_state() == StopState::Latched;
        view.stopping = run.stopping;
        view.can_start = self.can_start_belt();
        view.starting = run.start_asked.is_some();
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

    /// The quick button states, from the belt controller's targets only: the button of the
    /// clamped goal is requested; once no ramp is left, the machine took that target and the
    /// measured value is there, it is reached. Nothing while the run is not moving under the
    /// app's control (paused, stopping, no live data, reconnect gate not open): the screen must
    /// never claim a target the belt is not heading for. A value passed on the way is never
    /// marked, and a goal that matches no button marks none.
    fn mark_quick_targets(&self, run: &RunState, view: &mut RunView) {
        if view.phase != RunPhase::Running
            || run.stopping
            || !view.telemetry.live
            || self.belt.gate() != GateState::Open
        {
            return;
        }
        let t = &self.targets;
        let speed = match t.speed_goal {
            Some(goal) => Some((int(goal.centi_kmh()), false)),
            None => t.speed.map(|s| (int(s.centi_kmh()), true)),
        };
        let incline = match t.incline_goal {
            Some(goal) => Some((int(goal.deci_percent()), false)),
            None => t.incline.map(|i| (int(i.deci_percent()), true)),
        };
        // A button is compared by the speed its tap requests; it keeps its own figure.
        let figures: Vec<i32> = view.quick_speeds.iter().map(|b| b.value).collect();
        for button in &mut view.quick_speeds {
            button.value = i32::try_from(self.machine_speed(button.value)).unwrap_or(button.value);
        }
        mark_quick(
            &mut view.quick_speeds,
            speed,
            view.telemetry.speed,
            QUICK_SPEED_REACHED_WITHIN,
        );
        for (button, figure) in view.quick_speeds.iter_mut().zip(figures) {
            button.value = figure;
        }
        mark_quick(
            &mut view.quick_inclines,
            incline,
            view.telemetry.incline,
            QUICK_INCLINE_REACHED_WITHIN,
        );
    }

    fn progress(&self, w: &WorkoutRun) -> WorkoutProgress {
        let snapshot = w.engine.snapshot();
        let increment = EXACT_SPEED;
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
        let increment = EXACT_SPEED;
        let hold = self.hold();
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
                // The list shows what the workout asks; a step the belt controller holds at
                // a limit says where.
                let speed = target_speed(planned.step.target, snapshot.today_offset, increment);
                let incline = planned.step.incline.map_or(0, Incline::deci_percent);
                let held_speed = hold.held_speed(speed);
                let held_incline = hold.held_incline(incline);
                RunStep {
                    kind: workouts::step_kind(planned.step.kind),
                    end: workouts::step_end(planned.step.end),
                    duration_s,
                    distance_m,
                    speed: int(speed),
                    incline: int(incline),
                    speed_held: held_speed.is_some(),
                    held_speed: held_speed.map_or(0, int),
                    incline_held: held_incline.is_some(),
                    held_incline: held_incline.map_or(0, int),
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
            // The one sheet there is outside a run: the offer to set the deck level, after a
            // Stop that was held during a link loss.
            notices.reconnect = self.level_view();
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
                console_value: console.change.console_value,
                plan_value: console.change.plan_value.unwrap_or(0),
                has_plan: console.change.plan_value.is_some(),
                has_other: console.other.is_some(),
                other_value: console.other.map_or(0, |o| o.console_value),
                other_plan: console.other.and_then(|o| o.plan_value).unwrap_or(0),
                other_has_plan: console.other.is_some_and(|o| o.plan_value.is_some()),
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
        // after it there is nothing to resume. Not either while the machine has yet to say
        // whether the belt runs on as before: then the run goes on without a question.
        if ready
            && self.belt.gate() == GateState::AwaitingConfirmation
            && !self.belt.may_carry_on()
            && !run.stopping
            && !self.takes_no_commands()
        {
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
        let increment = EXACT_SPEED;
        let figures = figures(w.engine.plan(), snapshot.today_offset, increment);
        let caps = self.settings.caps();
        let first = snapshot.current;
        let over_cap = figures.over(&caps);
        // The sheet shows what the belt controller will write, not the plan's number: a step
        // above the user's limit or above the machine's maximum is held at the lower of the
        // two (the controller's clamp). The note names the one that holds the step.
        let hold = self.hold();
        let held_note = hold.note(
            figures.peak_speed,
            figures.peak_incline,
            self.settings.units,
        );
        StartConfirm {
            visible: true,
            workout_name: w.workout.name.clone(),
            belt_speed,
            belt_incline,
            first_speed: first
                .and_then(|info| info.speed.speed())
                .map_or(0, |s| int(s.centi_kmh().min(hold.speed))),
            first_incline: first
                .and_then(|info| info.incline)
                .map_or(0, |i| int(i.deci_percent().min(hold.incline))),
            first_end: first.map_or(view::StepEnd::Open, |info| workouts::step_end(info.end)),
            first_distance_m: first.map_or(0, |info| match info.end {
                StepEnd::Distance(d) => int(d.metres()),
                StepEnd::Time(_) | StepEnd::Open => 0,
            }),
            first_duration_s: first.map_or(0, |info| match info.end {
                StepEnd::Time(t) => secs(t),
                StepEnd::Distance(_) | StepEnd::Open => 0,
            }),
            peak_speed: int(figures.peak_speed),
            peak_incline: int(figures.peak_incline),
            cap_speed: int(caps.max_speed().centi_kmh()),
            cap_incline: int(caps.max_incline().deci_percent()),
            today_offset_s: int(snapshot.today_offset.secs_per_km()),
            over_cap,
            held_note,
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
            // Left open by a Stop that was held during a link loss: confirming sets the deck
            // level. Never together with an incline to take up again.
            if let Some(level) = offer.level {
                sheet.writes.push(PendingWrite {
                    target: TargetKind::Incline,
                    from: belt_incline,
                    to: int(level.deci_percent()),
                });
            }
        }
        if let Some(w) = &run.workout {
            let snapshot = w.engine.snapshot();
            if let Some(info) = snapshot.current {
                sheet.step_number = int(info.index).saturating_add(1);
                sheet.step_speed = info.speed.speed().map_or(0, |s| int(s.centi_kmh()));
                sheet.step_incline = info.incline.map_or(0, |i| int(i.deci_percent()));
                sheet.step_end = workouts::step_end(info.end);
            }
            match snapshot.step_remaining {
                Remaining::Time(left) => sheet.step_remaining_s = secs(left),
                Remaining::Distance(left) => sheet.step_remaining_m = int(left.metres()),
                Remaining::Open => {}
            }
        }
        sheet
    }

    /// The reconnect sheet in its "belt stopped" form, outside a run: the offer to set the
    /// deck level ([`App::level_due`]). Its one line is exactly the incline write that
    /// confirming would send.
    fn level_view(&self) -> ReconnectConfirm {
        let Some(level) = self.level_due() else {
            return ReconnectConfirm::default();
        };
        // Where the deck is by the machine's word on this link, not by an older one.
        let deck = self.belt.machine().measured_incline();
        let from = deck.map_or(0, |incline| int(incline.deci_percent()));
        ReconnectConfirm {
            visible: true,
            stopped: true,
            deck_known: deck.is_some(),
            belt_incline: from,
            writes: vec![PendingWrite {
                target: TargetKind::Incline,
                from,
                to: int(level.deci_percent()),
            }],
            ..ReconnectConfirm::default()
        }
    }

    fn workouts_view(&self) -> WorkoutsView {
        let zones = self.zone_table();
        let caps = self.settings.caps();
        let increment = EXACT_SPEED;
        let catalogue = &self.catalogue;
        let mut view = WorkoutsView {
            workouts: catalogue
                .entries()
                .map(|entry| workouts::summary(entry, &caps, increment))
                .collect(),
            templates_shown: catalogue.templates_shown(),
            zone_names: zones.iter().map(|(_, zone)| zone.name.clone()).collect(),
            zone_ranges: zones
                .iter()
                .map(|(_, zone)| super::pace_zones::range_text(zone.range, self.settings.units))
                .collect(),
            // -1: nothing selected (empty list).
            selected_index: if catalogue.selected().is_some() {
                int(catalogue.selected_index())
            } else {
                -1
            },
            name_error: catalogue.name_error().to_owned(),
            paste_error: catalogue.paste_error().to_owned(),
            undo_text: catalogue.undo_text(),
            profile_collapsed: self.settings.workout_profile_collapsed,
            dirty: catalogue.dirty(),
            can_save: catalogue.can_save(),
            selected_new: catalogue.selected_is_new(),
            save_error: catalogue.save_error().to_owned(),
            leave_prompt: catalogue.prompt(),
            editor_closed: self.editor_closed,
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
                    zones: &zones,
                    units: self.settings.units,
                    increment,
                    caps,
                },
            );
            view.selected_builtin = entry.builtin;
            view.selected_name.clone_from(&workout.name);
            if self.start_wanted {
                view.wanted_name.clone_from(&workout.name);
            }
            view.selected_duration_s = figures.duration.map_or(0, secs);
            view.selected_distance_m = figures.distance_m.map_or(0, int);
            view.selected_peak_speed = int(figures.peak_speed);
            view.selected_within_limits = !figures.over(&caps);
            view.can_start = workout.validate().is_ok();
            view.cap_message = cap_message;
            view.shorthand = workouts::shorthand(workout);
            view.editor_rows = rows;
        }
        view
    }

    fn settings_view(&self) -> SettingsView {
        let s = &self.settings;
        let (hr_suggestion, hr_suggestion_note) = self.hr_suggestion_view();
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
            pin_app: s.pin_app,
            gentle_stop: s.gentle_stop,
            gentle_stop_speed: int(s.gentle_stop_speed),
            gentle_stop_can_lower: s.gentle_stop_speed > GENTLE_STOP_SPEED_RANGE.0,
            gentle_stop_can_raise: s.gentle_stop_speed < GENTLE_STOP_SPEED_RANGE.1,
            ramp_lead: s.ramp_lead,
            export_fit_on_finish: s.export_fit_on_finish,
            density: s.density,
            cap_speed: int(s.cap_speed),
            cap_incline: int(s.cap_incline),
            ramp_rate: int(s.ramp_rate),
            ramp_preset: RampPreset::index_of_rate(s.ramp_rate).map_or(-1, int),
            features: self.flag_rows(|f| !DEVELOPER_FEATURES.contains(&f)),
            developer_features: self.flag_rows(|f| DEVELOPER_FEATURES.contains(&f)),
            machine_check: self.feature(Feature::MachineCheck),
            heart_rate_sensors: s.heart_rate_sensors,
            heart_rate_zones: s.heart_rate_zones,
            hr_zones_enabled: s.zones_on(),
            hr_max: int(s.hr_zones.max),
            hr_zones: s.hr_zones.view(),
            pace_zones_on: self.feature(Feature::PaceZones),
            pace_zones: s.pace_zones.rows(s.units),
            pace_can_add: s.pace_zones.can_add(),
            pace_unit: super::pace_zones::pace_unit(s.units).to_owned(),
            threshold_pace: s
                .pace_zones
                .threshold_pace()
                .map(|pace| super::fields::pace_text(pace, s.units))
                .unwrap_or_default(),
            threshold_hr: s.pace_zones.threshold_hr().map_or(0, i32::from),
            pace_error: self.pace_error.clone(),
            zwo_workouts: s.zwo_workouts,
            zwo_pace: s
                .zwo_pace
                .map(|secs| {
                    super::fields::pace_text(
                        fennecpace_core::units::Pace::from_secs_per_km(secs),
                        s.units,
                    )
                })
                .unwrap_or_default(),
            hr_suggestion,
            hr_suggestion_note,
            keep_screen_on_supported: self.screen_keeper,
            quick_speed_edit: self.quick_edit_view(QuickAxis::Speed),
            quick_incline_edit: self.quick_edit_view(QuickAxis::Incline),
            ramp_rate_text: super::fields::ramp_rate_label(s.ramp_rate, s.units),
            ramp_rate_number: super::fields::ramp_rate_number(s.ramp_rate, s.units),
            ramp_can_lower: s.ramp_rate > RAMP_RATE_RANGE.0,
            ramp_can_raise: s.ramp_rate < RAMP_RATE_RANGE.1,
            voice_available: self.voice_available,
            voice_unavailable: if self.voice_available {
                String::new()
            } else {
                self.voice_hint
                    .clone()
                    .unwrap_or_else(|| super::voice::TEXT_UNAVAILABLE.to_owned())
            },
            voice_messages: VoiceCategory::ALL
                .iter()
                .map(|&c| VoiceMessage {
                    title: c.title().to_owned(),
                    description: c.description().to_owned(),
                    on: s.voice_messages.is_on(c),
                })
                .collect(),
            voices_shown: self.voices_offered,
            voice_index: i32::try_from(s.voice.index()).unwrap_or(0),
            voice_options: super::voices::VoiceChoice::ALL
                .iter()
                .map(|v| v.label().to_owned())
                .collect(),
            voice_groups: super::voices::VoiceChoice::ALL
                .iter()
                .map(|v| v.group().label().to_owned())
                .collect(),
            voice_names: super::voices::VoiceChoice::ALL
                .iter()
                .map(|v| v.label())
                .collect::<Vec<_>>()
                .join(" "),
            voice_status: super::voices::status(
                s.voice,
                self.voice_stores[s.voice.index()],
                self.speaking,
                self.bundled_voice,
            ),
            voice_action: super::voices::action(
                s.voice,
                self.voice_stores[s.voice.index()],
                self.bundled_voice,
            ),
            voice_test_enabled: self.voice_available
                && super::voices::can_test(
                    s.voice,
                    self.voice_stores[s.voice.index()],
                    self.bundled_voice,
                ),
            mute_confirm: self
                .mute_pending
                .map_or_else(Default::default, |m| view::MuteConfirm {
                    visible: true,
                    title: m.title().to_owned(),
                    text: m.text().to_owned(),
                }),
        }
    }

    /// The switch rows of the experimental features that pass `keep`, in [`Feature::ALL`]
    /// order. Preview and stable features have their switch where they live, not here. The
    /// session log lives here, under Developer: its row stays whatever its stage.
    fn flag_rows(&self, keep: impl Fn(Feature) -> bool) -> Vec<FeatureFlag> {
        Feature::ALL
            .iter()
            .copied()
            .filter(|&f| (f.stage() == Stage::Experimental || f == Feature::RunLog) && keep(f))
            .map(|f| FeatureFlag {
                key: f.key().to_owned(),
                name: f.name().to_owned(),
                description: f.description().to_owned(),
                // "Session log" shows whether a log is recorded: flag and choice together.
                enabled: if f == Feature::RunLog {
                    self.recording()
                } else {
                    self.feature(f)
                },
            })
            .collect()
    }

    /// What the quick button editor offers for one list now.
    fn quick_edit_view(&self, axis: QuickAxis) -> QuickEditView {
        let list = self.quick_list(axis);
        let selected = self.quick_selected(axis);
        let can = |edit| quick::edit(axis, &list, selected, edit).is_some();
        QuickEditView {
            selected: int(selected),
            can_lower: can(quick::Edit::Step(-1)),
            can_raise: can(quick::Edit::Step(1)),
            can_add: can(quick::Edit::Add),
            can_remove: can(quick::Edit::Remove),
            is_default: !can(quick::Edit::Reset),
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

/// A speed goal counts as reached when the measured speed is less than this far off, in
/// 0.01 km/h: under 0.1 km/h, the same line as the run screen's "ramping to".
pub(super) const QUICK_SPEED_REACHED_WITHIN: i32 = 10;
/// An incline goal counts as reached when the measured incline is less than this far off, in
/// 0.1 %: at most 0.1 %.
pub(super) const QUICK_INCLINE_REACHED_WITHIN: i32 = 2;

/// Marks the button of `heading` (value, and whether the machine has it with no ramp left);
/// every other button, and a locked one, says nothing.
pub(super) fn mark_quick(
    buttons: &mut [QuickButton],
    heading: Option<(i32, bool)>,
    measured: i32,
    within: i32,
) {
    for b in buttons {
        b.state = match heading {
            Some((value, settled)) if value == b.value && !b.locked => {
                if settled && measured.abs_diff(value) < within.unsigned_abs() {
                    QuickState::Reached
                } else {
                    QuickState::Requested
                }
            }
            _ => QuickState::None,
        };
    }
}
