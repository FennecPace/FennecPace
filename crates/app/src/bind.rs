//! The thin Slint binding: copies a [`View`] into the globals and turns callbacks into
//! [`UiIntent`]s. No decisions are made here.

use std::sync::{Arc, Mutex, PoisonError};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use tokio::sync::mpsc::UnboundedSender;

use crate::driver::Message;
use crate::model::map::{MapIntent, Place, Size};
use crate::model::quick::{Edit as QuickEdit, QuickAxis};
use crate::model::sync::{Form, FormWay, SyncIntent};
use crate::model::typed;
use crate::model::view::{self, View};
use crate::model::{AutoLapChoice, Density, SettingKey, SimOp, UiIntent, Units, Volume};
use crate::run_export::RunFormat;
use crate::ui;

/// Views waiting for the UI thread, and the last one applied.
#[derive(Default)]
struct Slot {
    pending: Option<View>,
    applied: Option<View>,
}

/// Returns the push function for the driver. It keeps only the newest view and wakes the UI
/// thread once per batch, so a slow UI never queues stale views.
pub fn pusher(window: Weak<ui::AppWindow>) -> impl FnMut(View) + Send + 'static {
    let slot = Arc::new(Mutex::new(Slot::default()));
    move |next: View| {
        let wake = {
            let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
            let wake = guard.pending.is_none();
            guard.pending = Some(next);
            wake
        };
        if !wake {
            return;
        }
        let slot = Arc::clone(&slot);
        let window = window.clone();
        // Fails only once the event loop has quit; then nothing needs showing.
        let _ = slint::invoke_from_event_loop(move || {
            let (next, previous) = {
                let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
                (guard.pending.take(), guard.applied.take())
            };
            let Some(next) = next else { return };
            if let Some(window) = window.upgrade() {
                apply(&window, &next, previous.as_ref());
            }
            slot.lock().unwrap_or_else(PoisonError::into_inner).applied = Some(next);
        });
    }
}

fn s(text: &str) -> SharedString {
    SharedString::from(text)
}

fn model<T: Clone + 'static, U>(items: &[U], f: impl Fn(&U) -> T) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.iter().map(f).collect::<Vec<_>>()))
}

/// Sets each listed global property when its field differs from the previous view:
/// `field => setter` converts with `Into` (Copy values, enums bridged below, `String`);
/// `field => setter via convert` calls `convert(&field)`.
macro_rules! sync {
    ($prev:expr, $new:expr, $g:ident { $($field:ident => $set:ident $(via $convert:expr)?),+ $(,)? }) => {
        $(
            if $prev.is_none_or(|p| p.$field != $new.$field) {
                $g.$set(sync!(@convert $new.$field $(, $convert)?));
            }
        )+
    };
    (@convert $value:expr) => {
        $value.clone().into()
    };
    (@convert $value:expr, $convert:expr) => {
        $convert(&$value)
    };
}

/// `From` between a model enum and its Slint twin with the same variant names: `one` converts
/// the first into the second, `both` adds the reverse.
macro_rules! bridge {
    (one $from:ty, $to:ty { $($variant:ident),+ $(,)? }) => {
        impl From<$from> for $to {
            fn from(value: $from) -> Self {
                type From = $from;
                match value {
                    $(From::$variant => Self::$variant,)+
                }
            }
        }
    };
    (both $a:ty, $b:ty { $($variant:ident),+ $(,)? }) => {
        bridge!(one $a, $b { $($variant),+ });
        bridge!(one $b, $a { $($variant),+ });
    };
}

bridge!(one view::ScanState, ui::ScanState { Idle, Scanning });
bridge!(one view::SyncGroup, ui::SyncGroup { None, Apps, Browsers });
bridge!(one view::SyncPage, ui::SyncPage { Closed, Connect, Recovery, Overview, AddDevice, Devices, Trash });
bridge!(one view::SyncError, ui::SyncError { None, General, Address, Code, Link, Name, Password, Digits });
bridge!(one ui::SyncWay, FormWay { Code, Link, Password, Invite });
bridge!(one crate::model::foot_pod::WatchTone, ui::WatchTone { Off, Waiting, Connected, Sending, Attention });
bridge!(one view::DeviceKind, ui::DeviceKind { Treadmill, HeartRate });
bridge!(one view::DeviceStatus, ui::DeviceStatus { Available, Connecting, Connected, InControl, Failed, Reconnecting });
bridge!(one view::LinkState, ui::LinkState { Disconnected, Connecting, Connected, InControl, Lost });
bridge!(one view::Support, ui::Support { Unknown, Yes, No });
bridge!(one view::ControlResult, ui::ControlResult { NotRequested, Pending, Granted, Refused, TimedOut });
bridge!(one view::DespiteRefusal, ui::DespiteRefusal { No, Offered, Allowed });
bridge!(one view::RunMode, ui::RunMode { None, Free, Workout });
bridge!(one view::RunPhase, ui::RunPhase { WaitingForBelt, Running, Paused });
bridge!(one view::SpeedNote, ui::SpeedNote { None, SpeedingUp, AtSpeed });
bridge!(one view::QuickState, ui::QuickState { None, Requested, Reached });
bridge!(one view::StepState, ui::StepState { Done, Current, Upcoming });
bridge!(one view::TargetKind, ui::TargetKind { Speed, Incline });
bridge!(one view::ChartMarkerKind, ui::ChartMarkerKind { Lap, Step });
bridge!(one view::CloseAsk, ui::CloseAsk { StopAndQuit, NothingSent, QuitAnyway });
bridge!(one view::ToastTone, ui::ToastTone { Info, Warning });
bridge!(both view::Page, ui::Page { Devices, Workouts, History, Settings });
bridge!(one view::TransferSend, ui::TransferSend { Closed, Choose, Codes, TooMuch, Failed });
bridge!(one view::TransferReceive, ui::TransferReceive { Closed, Open, Reading, Failed });
bridge!(one view::LeavePrompt, ui::LeavePrompt { None, Leave, Start });
bridge!(one view::EditorRowKind, ui::EditorRowKind { Step, Repeat });
bridge!(both view::StepKind, ui::StepKind { Warmup, Work, Recover, Cooldown, Other });
bridge!(both view::StepEnd, ui::StepEnd { Time, Distance, Open });
bridge!(both view::TargetMode, ui::TargetMode { Pace, Speed, Keep, Named, Zone, NoTarget });
bridge!(one ui::EditorField, view::EditorField { End, Target, Incline, Note, RepeatCount, Zone });
bridge!(one ui::PaceAction, crate::model::types::PaceAction {
    Rename, SlowStep, FastStep, SlowTyped, FastTyped, Reset, Add, Delete,
    ThresholdPaceStep, ThresholdPaceTyped, ThresholdPaceClear,
    ThresholdHrStep, ThresholdHrTyped, ThresholdHrClear,
    ApplySuggestion, ApplyHrSuggestion,
});
bridge!(both Units, ui::UnitSystem { Metric, Imperial });
bridge!(both AutoLapChoice, ui::AutoLap { Off, OneKm, OneMile, Custom });
bridge!(both Density, ui::Density { Auto, Touch, Compact });
bridge!(both Volume, ui::Volume { Quiet, Normal, Loud });
bridge!(one view::CheckStage, ui::CheckStage {
    Closed, Connecting, Reading, Listening, Failed, Result, TestConnecting, TestConfirm, Testing,
});
bridge!(one view::CheckVerdict, ui::CheckVerdict { Unknown, Works, ShouldWork, WorksPartly, ControlFailed, DataOnly, NotFtms });
bridge!(one view::ConsoleAsk, ui::ConsoleAsk { Nothing, Start, Stop });
bridge!(one view::StepMark, ui::StepMark { Pending, Current, Ok, Warning, Skipped, Failed });
bridge!(one view::LogStatus, ui::LogStatus { Off, Recording, Full, Stopped });
bridge!(one ui::QuickAxis, QuickAxis { Speed, Incline });

/// The model's name of a typed stepper value; `zone` is the zone number of `HrZoneUpper`.
const fn typed_target(kind: ui::SteppedValue, zone: i32) -> typed::Target {
    match kind {
        ui::SteppedValue::CapSpeed => typed::Target::CapSpeed,
        ui::SteppedValue::CapIncline => typed::Target::CapIncline,
        ui::SteppedValue::InclineStep => typed::Target::InclineStep,
        ui::SteppedValue::InclineOffset => typed::Target::InclineOffset,
        ui::SteppedValue::RampRate => typed::Target::RampRate,
        ui::SteppedValue::GentleStopSpeed => typed::Target::GentleStopSpeed,
        ui::SteppedValue::CustomLap => typed::Target::CustomLap,
        ui::SteppedValue::HrMax => typed::Target::HrMax,
        ui::SteppedValue::HrZoneUpper => typed::Target::HrZoneUpper(zone),
        ui::SteppedValue::QuickSpeed => typed::Target::Quick(QuickAxis::Speed),
        ui::SteppedValue::QuickIncline => typed::Target::Quick(QuickAxis::Incline),
    }
}
bridge!(one ui::SettingOption, SettingKey {
    LapSound, AutoLapInWorkouts, CountdownBeeps, Sounds, VoiceCues, KeepScreenOn, PinApp,
    HeartRateSensors, HeartRateZones, GentleStop, RampLead, ExportFitOnFinish, ZwoWorkouts, MapPictures,
});

/// Copies `next` into the globals, skipping what did not change since `previous`.
fn apply(window: &ui::AppWindow, next: &View, previous: Option<&View>) {
    connection(window, &next.connection, previous.map(|p| &p.connection));
    run(window, &next.run, previous.map(|p| &p.run));
    notices(window, &next.notices, previous.map(|p| &p.notices));
    transfer(window, &next.transfer, previous.map(|p| &p.transfer));
    data_sync(window, &next.sync, previous.map(|p| &p.sync));
    workouts(window, &next.workouts, previous.map(|p| &p.workouts));
    history(window, &next.history, previous.map(|p| &p.history));
    settings(window, &next.settings, previous.map(|p| &p.settings));
    sim(window, &next.sim, previous.map(|p| &p.sim));
    check(window, &next.check, previous.map(|p| &p.check));
    troubleshooting(
        window,
        &next.troubleshooting,
        previous.map(|p| &p.troubleshooting),
    );
    data(window, &next.data, previous.map(|p| &p.data));
    share(window, &next.share, previous.map(|p| &p.share));
    updates(window, &next.update, previous.map(|p| &p.update));
    safety_notice(
        window,
        &next.safety_notice,
        previous.map(|p| &p.safety_notice),
    );
    if previous.is_none_or(|p| p.nav.serial != next.nav.serial) && next.nav.serial != 0 {
        window.global::<ui::Nav>().set_page(next.nav.page.into());
    }
    if next.quit && previous.is_none_or(|p| !p.quit) {
        // The model allows the window to close: no run is open, or the run was ended first.
        // Hiding the last window ends the event loop.
        if let Err(error) = window.hide() {
            eprintln!("fennecpace: the window could not be closed: {error}");
        }
    }
}

fn capabilities(c: &view::Capabilities) -> ui::Capabilities {
    ui::Capabilities {
        known: c.known,
        data: c.data.into(),
        speed_target: c.speed_target.into(),
        incline_target: c.incline_target.into(),
        start_stop: c.start_stop.into(),
        status_events: c.status_events.into(),
        speed_min: c.speed_min,
        speed_max: c.speed_max,
        speed_step: c.speed_step,
        incline_min: c.incline_min,
        incline_max: c.incline_max,
        incline_step: c.incline_step,
        firmware: s(&c.firmware),
    }
}

fn connection(w: &ui::AppWindow, n: &view::ConnectionView, p: Option<&view::ConnectionView>) {
    let g = w.global::<ui::Connection>();
    sync!(p, n, g {
        scan_state => set_scan_state,
        scan_message => set_scan_message,
        has_treadmill => set_has_treadmill,
        has_sensor => set_has_sensor,
        devices => set_devices via |v: &Vec<view::Device>| model(v, |d| ui::Device {
            id: s(&d.id),
            name: s(&d.name),
            detail: s(&d.detail),
            kind: d.kind.into(),
            status: d.status.into(),
            simulated: d.simulated,
            saved: d.saved,
        }),
        hr_sensors_enabled => set_hr_sensors_enabled,
        simulator_enabled => set_simulator_enabled,
        simulator_status => set_simulator_status,
        link => set_link,
        treadmill_name => set_treadmill_name,
        heart_rate => set_heart_rate,
        heart_rate_source => set_heart_rate_source via s,
        capabilities => set_capabilities via capabilities,
        last_machine => set_last_machine via capabilities,
        last_machine_note => set_last_machine_note via s,
        control_result => set_control_result,
        despite_refusal => set_despite_refusal,
        incline_offset => set_incline_offset,
        incline_press => set_incline_press,
        incline_offset_room => set_incline_offset_room,
        incline_offset_open => set_incline_offset_open,
        watch => set_watch via watch,
    });
}

/// The Watch section (feature `foot-pod`).
fn watch(w: &crate::model::foot_pod::WatchView) -> ui::Watch {
    ui::Watch {
        enabled: w.enabled,
        available: w.available,
        on: w.on,
        status: s(&w.status),
        reason: s(&w.reason),
        tone: w.tone.into(),
        action: s(&w.action),
        about: s(&w.about),
        limit: s(&w.limit),
        hint_title: s(&w.hint_title),
        hint: s(&w.hint),
    }
}

fn run(w: &ui::AppWindow, n: &view::RunView, p: Option<&view::RunView>) {
    let g = w.global::<ui::Run>();
    let shown = p.map(|p| &p.route.tiles);
    if shown != Some(&n.route.tiles) {
        g.set_route_tiles(map_tiles(&n.route.tiles, shown, &g.get_route_tiles()));
    }
    sync!(p, n, g {
        route => set_route via route,
        mode => set_mode,
        phase => set_phase,
        telemetry => set_telemetry via |t: &view::Telemetry| ui::Telemetry {
            live: t.live,
            data_age_s: t.data_age_s,
            speed: t.speed,
            incline: t.incline,
            distance_m: t.distance_m,
            elapsed_s: t.elapsed_s,
            heart_rate: t.heart_rate,
            hr_zone: t.hr_zone,
            kcal: t.kcal,
            climb_m: t.climb_m,
            lap_number: t.lap_number,
            lap_distance_m: t.lap_distance_m,
            lap_elapsed_s: t.lap_elapsed_s,
        },
        targets => set_targets via |t: &view::Targets| ui::Targets {
            speed: t.speed,
            speed_accepted: t.speed_accepted,
            incline: t.incline,
            incline_accepted: t.incline_accepted,
            speed_pending: t.speed_pending,
            speed_requested: t.speed_requested,
            incline_pending: t.incline_pending,
            incline_requested: t.incline_requested,
        },
        speed_writable => set_speed_writable,
        incline_writable => set_incline_writable,
        speed_at_limit => set_speed_at_limit,
        incline_at_limit => set_incline_at_limit,
        stop_latched => set_stop_latched,
        stopping => set_stopping,
        can_start => set_can_start,
        starting => set_starting,
        finished => set_finished via |f: &view::FinishedView| ui::RunFinished {
            visible: f.visible,
            workout: f.workout,
            belt_may_move: f.belt_may_move,
            detail: run_detail(&f.detail),
        },
        ramp_rate => set_ramp_rate,
        chart => set_chart via |v: &Vec<view::ChartPoint>| model(v, chart_point),
        chart_has_hr => set_chart_has_hr,
        chart_markers => set_chart_markers via |v: &Vec<view::ChartMarker>| model(v, chart_marker),
        countdown => set_countdown,
        speed_note => set_speed_note,
        quick_speeds => set_quick_speeds via |v: &Vec<view::QuickButton>| model(v, quick),
        quick_inclines => set_quick_inclines via |v: &Vec<view::QuickButton>| model(v, quick),
        laps => set_laps via |v: &Vec<view::Lap>| model(v, lap),
        lap_flash => set_lap_flash via |f: &view::LapFlash| ui::LapFlash {
            serial: f.serial,
            number: f.number,
            distance_m: f.distance_m,
            time_ms: f.time_ms,
            avg_hr: f.avg_hr,
        },
        workout => set_workout via |w: &view::WorkoutProgress| ui::WorkoutProgress {
            name: s(&w.name),
            step_index: w.step_index,
            step_count: w.step_count,
            step_end: w.step_end.into(),
            step_remaining_s: w.step_remaining_s,
            step_total_s: w.step_total_s,
            step_remaining_m: w.step_remaining_m,
            step_total_m: w.step_total_m,
            total_elapsed_s: w.total_elapsed_s,
            total_s: w.total_s,
            today_offset_s: w.today_offset_s,
            timer_paused: w.timer_paused,
            in_repeat: w.in_repeat,
            target_overridden: w.target_overridden,
        },
        steps => set_steps via |v: &Vec<view::RunStep>| model(v, |r| ui::RunStep {
            kind: r.kind.into(),
            end: r.end.into(),
            duration_s: r.duration_s,
            distance_m: r.distance_m,
            speed: r.speed,
            incline: r.incline,
            no_target: r.no_target,
            state: r.state.into(),
            speed_held: r.speed_held,
            held_speed: r.held_speed,
            incline_held: r.incline_held,
            held_incline: r.held_incline,
        }),
    });
}

/// The map's pictures. Those of `before`, shown in `model`, are taken from there: reading a file
/// again for each picture that arrives would hold up the UI.
fn map_tiles(
    tiles: &[view::MapTile],
    before: Option<&Vec<view::MapTile>>,
    shown: &ModelRc<ui::MapTile>,
) -> ModelRc<ui::MapTile> {
    model(tiles, |t| ui::MapTile {
        left: t.left,
        top: t.top,
        width: t.width,
        height: t.height,
        picture: before
            .and_then(|v| v.iter().position(|b| b.file == t.file))
            .and_then(|i| shown.row_data(i))
            .map(|tile| tile.picture)
            // A file that cannot be read leaves its square empty.
            .or_else(|| slint::Image::load_from_path(&t.file).ok())
            .unwrap_or_default(),
    })
}

fn route(r: &view::RouteView) -> ui::RouteView {
    let spot = |p: view::MapSpot| ui::MapSpot { x: p.x, y: p.y };
    ui::RouteView {
        visible: r.visible,
        line: s(&r.line),
        done: s(&r.done),
        part: s(&r.part),
        hills_part: spot(r.hills_part),
        start: spot(r.start),
        end: spot(r.end),
        on_way: r.on_way,
        here: spot(r.here),
        here_m: r.here_m,
        length_m: r.length_m,
        climb_m: r.climb_m,
        has_hills: r.has_hills,
        hills: s(&r.hills),
        hills_here: r.hills_here,
        whole: r.whole,
        can_load: r.can_load,
        held: r.held,
        note: s(&r.note),
    }
}

fn notices(w: &ui::AppWindow, n: &view::NoticesView, p: Option<&view::NoticesView>) {
    let g = w.global::<ui::Notices>();
    sync!(p, n, g {
        start_confirm => set_start_confirm via |c: &view::StartConfirm| ui::StartConfirm {
            visible: c.visible,
            workout_name: s(&c.workout_name),
            belt_speed: c.belt_speed,
            belt_incline: c.belt_incline,
            first_speed: c.first_speed,
            first_incline: c.first_incline,
            first_end: c.first_end.into(),
            first_duration_s: c.first_duration_s,
            first_distance_m: c.first_distance_m,
            peak_speed: c.peak_speed,
            peak_incline: c.peak_incline,
            cap_speed: c.cap_speed,
            cap_incline: c.cap_incline,
            today_offset_s: c.today_offset_s,
            over_cap: c.over_cap,
            held_note: s(&c.held_note),
        },
        console_override => set_console_override via |c: &view::ConsoleOverride| {
            ui::ConsoleOverride {
                visible: c.visible,
                target: c.target.into(),
                console_value: c.console_value,
                plan_value: c.plan_value,
                has_plan: c.has_plan,
                has_other: c.has_other,
                other_value: c.other_value,
                other_plan: c.other_plan,
                other_has_plan: c.other_has_plan,
                in_workout: c.in_workout,
            }
        },
        link_lost => set_link_lost via |l: &view::LinkLost| ui::LinkLost {
            visible: l.visible,
            attempt: l.attempt,
            data_age_s: l.data_age_s,
        },
        reconnect => set_reconnect via |r: &view::ReconnectConfirm| ui::ReconnectConfirm {
            visible: r.visible,
            belt_speed: r.belt_speed,
            belt_incline: r.belt_incline,
            step_number: r.step_number,
            step_speed: r.step_speed,
            step_incline: r.step_incline,
            step_end: r.step_end.into(),
            step_remaining_s: r.step_remaining_s,
            step_remaining_m: r.step_remaining_m,
            writes: model(&r.writes, |w| ui::PendingWrite {
                target: w.target.into(),
                from: w.from,
                to: w.to,
            }),
            stopped: r.stopped,
            deck_known: r.deck_known,
        },
        command_failure => set_command_failure via |f: &view::CommandFailure| {
            ui::CommandFailure {
                visible: f.visible,
                title: s(&f.title),
                message: s(&f.message),
            }
        },
        close => set_close via |c: &view::CloseConfirm| ui::CloseConfirm {
            visible: c.visible,
            ask: c.ask.into(),
            link_down: c.link_down,
            slows_only: c.slows_only,
            gentle: c.gentle,
            stopping: c.stopping,
        },
        toasts => set_toasts via |v: &Vec<view::Toast>| model(v, toast),
        recent => set_recent via |v: &Vec<view::Toast>| model(v, toast),
    });
}

fn toast(t: &view::Toast) -> ui::Toast {
    ui::Toast {
        id: t.id,
        title: s(&t.title),
        message: s(&t.message),
        tone: t.tone.into(),
    }
}

fn workouts(w: &ui::AppWindow, n: &view::WorkoutsView, p: Option<&view::WorkoutsView>) {
    let g = w.global::<ui::Workouts>();
    if p.is_none_or(|p| p.editor_rows != n.editor_rows) {
        let same_workout = p.is_some_and(|p| p.selected_index == n.selected_index);
        set_editor_rows(
            &g,
            n.editor_rows.iter().map(editor_row).collect(),
            same_workout,
        );
    }
    let shown = p.map(|p| &p.route.tiles);
    if shown != Some(&n.route.tiles) {
        g.set_route_tiles(map_tiles(&n.route.tiles, shown, &g.get_route_tiles()));
    }
    sync!(p, n, g {
        route => set_route via route,
        workouts => set_workouts via |v: &Vec<view::WorkoutSummary>| model(v, |w| {
            ui::WorkoutSummary {
                id: s(&w.id),
                name: s(&w.name),
                builtin: w.builtin,
                duration_s: w.duration_s,
                distance_m: w.distance_m,
                peak_speed: w.peak_speed,
                peak_incline: w.peak_incline,
                low_incline: w.low_incline,
                over_cap: w.over_cap,
                over_text: s(&w.over_text),
                profile: model(&w.profile, profile_bar),
                steps: w.steps,
                group: s(&w.group),
                description: s(&w.description),
            }
        }),
        templates_shown => set_templates_shown,
        selected_index => set_selected_index,
        selected_builtin => set_selected_builtin,
        selected_name => set_selected_name,
        wanted_name => set_wanted_name,
        selected_duration_s => set_selected_duration_s,
        selected_distance_m => set_selected_distance_m,
        selected_peak_speed => set_selected_peak_speed,
        selected_within_limits => set_selected_within_limits,
        cap_message => set_cap_message,
        can_start => set_can_start,
        zone_names => set_zone_names via |v: &Vec<String>| model(v, |t| s(t)),
        zone_ranges => set_zone_ranges via |v: &Vec<String>| model(v, |t| s(t)),
        name_error => set_name_error,
        shorthand => set_shorthand,
        paste_error => set_paste_error,
        undo_text => set_undo_text,
        profile_collapsed => set_profile_collapsed,
        dirty => set_dirty,
        can_save => set_can_save,
        selected_new => set_selected_new,
        save_error => set_save_error,
        leave_prompt => set_leave_prompt,
        editor_closed => set_editor_closed,
    });
}

/// Shows the editor's rows. While the same workout stays open with as many rows, the rows
/// that differ are written into the model already shown: a new model would build every row
/// again, and the control with the keyboard focus (a drop-down set with the arrow keys)
/// would lose it with each change.
fn set_editor_rows(g: &ui::Workouts<'_>, rows: Vec<ui::EditorRow>, same_workout: bool) {
    let shown = g.get_editor_rows();
    match shown.as_any().downcast_ref::<VecModel<ui::EditorRow>>() {
        Some(model) if same_workout && model.row_count() == rows.len() => {
            for (i, row) in rows.into_iter().enumerate() {
                if model.row_data(i).as_ref() != Some(&row) {
                    model.set_row_data(i, row);
                }
            }
        }
        _ => g.set_editor_rows(ModelRc::new(VecModel::from(rows))),
    }
}

fn editor_row(r: &view::EditorRow) -> ui::EditorRow {
    ui::EditorRow {
        kind: r.kind.into(),
        block: r.block,
        step: r.step,
        in_repeat: r.in_repeat,
        in_outer: r.in_outer,
        outer: r.outer,
        step_kind: r.step_kind.into(),
        end: r.end.into(),
        end_text: s(&r.end_text),
        target: r.target.into(),
        target_text: s(&r.target_text),
        belt_speed: r.belt_speed,
        belt_pace_s: r.belt_pace_s,
        incline_text: s(&r.incline_text),
        hills: r.hills,
        hills_text: s(&r.hills_text),
        note: s(&r.note),
        repeat_count: r.repeat_count,
        skip_last_recovery: r.skip_last_recovery,
        can_move_up: r.can_move_up,
        can_move_down: r.can_move_down,
        error: s(&r.error),
        over_cap: r.over_cap,
        over_text: s(&r.over_text),
        speed_over: r.speed_over,
        incline_over: r.incline_over,
        zone_index: r.zone_index,
        zone_removed: r.zone_removed,
    }
}

fn history(w: &ui::AppWindow, n: &view::HistoryView, p: Option<&view::HistoryView>) {
    let g = w.global::<ui::History>();
    sync!(p, n, g {
        runs => set_runs via |v: &Vec<view::RunSummary>| model(v, |r| ui::RunSummary {
            id: s(&r.id),
            date: s(&r.date),
            name: s(&r.name),
            distance_m: r.distance_m,
            duration_s: r.duration_s,
            avg_hr: r.avg_hr,
            note: s(&r.note),
            simulated: r.simulated,
            imported: r.imported,
        }),
        selected_index => set_selected_index,
        undo_text => set_undo_text,
        export_busy => set_export_busy,
        export_ok => set_export_ok,
        export_message => set_export_message,
        can_export_zwo => set_can_export_zwo,
        detail => set_detail via run_detail,
        replay => set_replay via |r: &view::ReplayView| ui::ReplayView {
            open: r.open,
            playing: r.playing,
            rate: r.rate,
            at_ms: r.at_ms,
            end_s: r.end_s,
            distance_m: r.distance_m,
            speed: r.speed,
            incline: r.incline,
            hr: r.hr,
            previous_s: r.previous_s,
            next_s: r.next_s,
            step: ui::ReplayStep {
                number: r.step.number,
                count: r.step.count,
                kind: r.step.kind.into(),
                speed: r.step.speed,
                left_s: r.step.left_s,
                done: r.step.done,
                bar: r.step.bar,
                bar_done: r.step.bar_done,
            },
        },
    });
}

fn run_detail(d: &view::RunDetail) -> ui::RunDetail {
    ui::RunDetail {
        title: s(&d.title),
        distance_m: d.distance_m,
        duration_s: d.duration_s,
        elapsed_s: d.elapsed_s,
        avg_hr: d.avg_hr,
        max_hr: d.max_hr,
        kcal: d.kcal,
        climb_m: d.climb_m,
        laps: model(&d.laps, lap),
        chart: model(&d.chart, chart_point),
        markers: model(&d.markers, chart_marker),
        max_speed: d.max_speed,
        max_incline: d.max_incline,
        zone_times: model(&d.zone_times, |z| ui::ZoneTime {
            number: z.number,
            name: s(&z.name),
            low: z.low,
            high: z.high,
            time_s: z.time_s,
            share: z.share,
        }),
        loading: d.loading,
        plan: model(&d.plan, profile_bar),
        plan_peak: d.plan_peak,
        plan_note: s(&d.plan_note),
    }
}

fn profile_bar(b: &view::ProfileBar) -> ui::ProfileBar {
    ui::ProfileBar {
        weight: b.weight,
        start: b.start,
        speed: b.speed,
        incline: b.incline,
        keeps_incline: b.keeps_incline,
        kind: b.kind.into(),
        open: b.open,
        row: b.row,
        block: b.block,
        rounds: b.rounds,
        group_weight: b.group_weight,
        outer_block: b.outer_block,
        outer_rounds: b.outer_rounds,
        outer_weight: b.outer_weight,
        levels: b.levels,
        step_weight: b.step_weight,
    }
}

fn settings(w: &ui::AppWindow, n: &view::SettingsView, p: Option<&view::SettingsView>) {
    let g = w.global::<ui::Settings>();
    sync!(p, n, g {
        units => set_units,
        auto_lap => set_auto_lap,
        auto_lap_custom_m => set_auto_lap_custom_m,
        auto_lap_room => set_auto_lap_room,
        lap_sound => set_lap_sound,
        auto_lap_in_workouts => set_auto_lap_in_workouts,
        countdown_beeps => set_countdown_beeps,
        sounds => set_sounds,
        volume => set_volume,
        voice_cues => set_voice_cues,
        keep_screen_on => set_keep_screen_on,
        pin_app => set_pin_app,
        gentle_stop => set_gentle_stop,
        gentle_stop_speed => set_gentle_stop_speed,
        gentle_stop_room => set_gentle_stop_room,
        ramp_lead => set_ramp_lead,
        export_fit_on_finish => set_export_fit_on_finish,
        map_pictures => set_map_pictures,
        zwo_workouts => set_zwo_workouts,
        zwo_race => set_zwo_race,
        zwo_pace => set_zwo_pace,
        density => set_density,
        cap_speed => set_cap_speed,
        cap_incline => set_cap_incline,
        cap_speed_room => set_cap_speed_room,
        cap_incline_room => set_cap_incline_room,
        incline_step => set_incline_step,
        incline_step_preset => set_incline_step_preset,
        incline_step_room => set_incline_step_room,
        hr_max_room => set_hr_max_room,
        threshold_hr_room => set_threshold_hr_room,
        ramp_rate => set_ramp_rate,
        ramp_preset => set_ramp_preset,
        features => set_features via flags,
        developer_features => set_developer_features via flags,
        machine_check => set_machine_check,
        heart_rate_sensors => set_heart_rate_sensors,
        heart_rate_zones => set_heart_rate_zones,
        hr_zones_enabled => set_hr_zones_enabled,
        hr_max => set_hr_max,
        hr_zones => set_hr_zones via |v: &Vec<view::HrZone>| model(v, |z| ui::HrZone {
            number: z.number,
            name: s(&z.name),
            low: z.low,
            high: z.high,
        }),
        pace_zones_on => set_pace_zones_on,
        pace_zones => set_pace_zones via |v: &Vec<view::PaceZoneRow>| model(v, |z| ui::PaceZoneRow {
            name: s(&z.name),
            builtin: z.builtin,
            slow: s(&z.slow),
            fast: s(&z.fast),
            range: s(&z.range),
            speeds: s(&z.speeds),
            mid_speed: z.mid_speed,
            can_reset: z.can_reset,
            suggested: s(&z.suggested),
            suggested_speeds: s(&z.suggested_speeds),
            changes: z.changes,
        }),
        pace_can_add => set_pace_can_add,
        pace_unit => set_pace_unit,
        threshold_pace => set_threshold_pace,
        threshold_hr => set_threshold_hr,
        pace_error => set_pace_error,
        hr_suggestion => set_hr_suggestion via |v: &Vec<view::HrSuggestion>| model(v, |z| ui::HrSuggestion {
            name: s(&z.name),
            current: s(&z.current),
            suggested: s(&z.suggested),
        }),
        hr_suggestion_note => set_hr_suggestion_note,
        keep_screen_on_supported => set_keep_screen_on_supported,
        quick_speed_edit => set_quick_speed_edit via quick_edit,
        quick_incline_edit => set_quick_incline_edit via quick_edit,
        ramp_rate_text => set_ramp_rate_text,
        ramp_rate_number => set_ramp_rate_number,
        ramp_room => set_ramp_room,
        voice_available => set_voice_available,
        voice_unavailable => set_voice_unavailable via s,
        voice_messages => set_voice_messages via |v: &Vec<view::VoiceMessage>| model(v, |m| ui::VoiceMessage {
            title: s(&m.title),
            description: s(&m.description),
            on: m.on,
        }),
        voices_shown => set_voices_shown,
        voice_index => set_voice_index,
        voice_options => set_voice_options via |v: &Vec<String>| model(v, |t| s(t)),
        voice_groups => set_voice_groups via |v: &Vec<String>| model(v, |t| s(t)),
        voice_names => set_voice_names via s,
        voice_status => set_voice_status via s,
        voice_action => set_voice_action via s,
        voice_test_enabled => set_voice_test_enabled,
        mute_confirm => set_mute_confirm via |m: &view::MuteConfirm| ui::MuteConfirm {
            visible: m.visible,
            title: s(&m.title),
            text: s(&m.text),
        },
    });
}

fn flags(v: &[view::FeatureFlag]) -> ModelRc<ui::FeatureFlag> {
    model(v, |f| ui::FeatureFlag {
        key: s(&f.key),
        name: s(&f.name),
        description: s(&f.description),
        enabled: f.enabled,
    })
}

impl From<view::StepRoom> for ui::StepRoom {
    fn from(room: view::StepRoom) -> Self {
        Self {
            lower: room.lower,
            raise: room.raise,
        }
    }
}

fn quick_edit(e: &view::QuickEditView) -> ui::QuickEdit {
    ui::QuickEdit {
        selected: e.selected,
        can_lower: e.can_lower,
        can_raise: e.can_raise,
        can_add: e.can_add,
        can_remove: e.can_remove,
        is_default: e.is_default,
    }
}

fn troubleshooting(
    w: &ui::AppWindow,
    n: &view::TroubleshootingView,
    p: Option<&view::TroubleshootingView>,
) {
    let g = w.global::<ui::Troubleshooting>();
    sync!(p, n, g {
        recording => set_recording,
        status => set_status,
        exporting => set_exporting,
        export_ok => set_export_ok,
        export_message => set_export_message,
    });
}

fn updates(w: &ui::AppWindow, n: &view::UpdateView, p: Option<&view::UpdateView>) {
    let g = w.global::<ui::Updates>();
    sync!(p, n, g {
        version => set_version,
        enabled => set_enabled,
        line => set_line,
        note => set_note,
        can_check => set_can_check,
        has_page => set_has_page,
        can_update => set_can_update,
        restart => set_restart,
        from_store => set_from_store,
    });
}

/// Copies the safety notice into its global. Also called once by `attach` before the driver
/// starts, so the notice is up from the first frame.
pub fn safety_notice(
    w: &ui::AppWindow,
    n: &view::SafetyNoticeView,
    p: Option<&view::SafetyNoticeView>,
) {
    let g = w.global::<ui::SafetyNotice>();
    sync!(p, n, g {
        shown => set_shown,
        title => set_title,
        lead => set_lead,
        points => set_points via |v: &Vec<String>| model(v, |t: &String| s(t)),
        agree => set_agree,
        quit => set_quit,
        close => set_close,
    });
}

fn sim(w: &ui::AppWindow, n: &view::SimConsoleView, p: Option<&view::SimConsoleView>) {
    let g = w.global::<ui::SimConsole>();
    sync!(p, n, g {
        visible => set_visible,
        running => set_running,
        speed => set_speed,
        target_speed => set_target_speed,
        incline => set_incline,
        safety_key_in => set_safety_key_in,
        link_dropped => set_link_dropped,
        sensor_available => set_sensor_available,
        sensor_contact => set_sensor_contact,
        sensor_in_range => set_sensor_in_range,
    });
}

fn fact(f: &view::Fact) -> ui::Fact {
    ui::Fact {
        key: s(&f.key),
        value: s(&f.value),
    }
}

fn import_row(r: &view::ImportFileRow) -> ui::ImportFileRow {
    ui::ImportFileRow {
        name: s(&r.name),
        detail: s(&r.detail),
    }
}

fn data(w: &ui::AppWindow, n: &view::DataView, p: Option<&view::DataView>) {
    let g = w.global::<ui::YourData>();
    sync!(p, n, g {
        import_available => set_import_available,
        import_hint => set_import_hint,
        busy => set_busy,
        busy_text => set_busy_text,
        ok => set_ok,
        message => set_message,
        confirm_open => set_confirm_open,
        confirm_file => set_confirm_file,
        confirm_counts => set_confirm_counts,
        confirm_partial => set_confirm_partial,
        choose_open => set_choose_open,
        choose_files => set_choose_files via |v: &Vec<view::ImportFileRow>| model(v, import_row),
        choose_empty => set_choose_empty,
    });
}

/// Pixels a module of the QR code is drawn with before the UI scales it: enough for a sharp
/// code at any size the sheet shows it in.
const QR_SCALE: usize = 8;

/// The image of the link's QR code, black on white with its light border; empty for no link.
fn qr_image(link: &crate::transfer::link::LinkText) -> slint::Image {
    let Some(qr) = (!link.is_empty())
        .then(|| crate::transfer::qr::Qr::encode(link.expose()))
        .flatten()
    else {
        return slint::Image::default();
    };
    let (side, rgba) = qr.rgba(QR_SCALE);
    let Ok(side) = u32::try_from(side) else {
        return slint::Image::default();
    };
    slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
        &rgba, side, side,
    ))
}

fn transfer(w: &ui::AppWindow, n: &view::TransferView, p: Option<&view::TransferView>) {
    let g = w.global::<ui::PhoneTransfer>();
    sync!(p, n, g {
        send_offered => set_send_offered,
        receive_offered => set_receive_offered,
        scan_offered => set_scan_offered,
        send => set_send,
        send_workouts_only => set_send_workouts_only,
        send_everything => set_send_everything,
        send_names => set_send_names via |v: &Vec<String>| model(v, |n| s(n)),
        send_picked => set_send_picked via |v: &Vec<bool>| model(v, |b| *b),
        send_summary => set_send_summary,
        send_summary_warning => set_send_summary_warning,
        send_can_make => set_send_can_make,
        send_link => set_code via qr_image,
        send_page => set_send_page,
        send_pages => set_send_pages,
        send_contents => set_send_contents,
        send_message => set_send_message,
        send_can_leave_out => set_send_can_leave_out,
        send_can_turn => set_send_can_turn,
        send_turning => set_send_turning,
        receive => set_receive,
        receive_slots => set_receive_slots via |v: &Vec<bool>| model(v, |b| *b),
        receive_have => set_receive_have,
        receive_count => set_receive_count,
        receive_title => set_receive_title,
        receive_message => set_receive_message,
    });
}

fn data_sync(w: &ui::AppWindow, n: &view::SyncView, p: Option<&view::SyncView>) {
    let g = w.global::<ui::DataSync>();
    let texts = |v: &[String; 4]| model(v, |t| s(t));
    let secret = |v: &crate::sync::Secret| s(v.expose());
    let row = |r: &view::SyncRow| ui::SyncRow {
        starts: r.starts.into(),
        title: s(&r.title),
        note: s(&r.note),
    };
    // The texts to fill in go before `filled`, which tells the sheet to take them.
    sync!(p, n, g {
        offered => set_offered,
        can_open => set_can_open,
        row => set_row,
        trouble => set_trouble,
        connected => set_connected,
        signed_in => set_signed_in,
        fill_address => set_fill_address,
        fill_code => set_fill_code via secret,
        filled => set_filled,
        page => set_page,
        busy => set_busy,
        syncing => set_syncing,
        account => set_account,
        server => set_server,
        headline => set_headline,
        status => set_status,
        in_step => set_in_step,
        question => set_question via texts,
        can_answer => set_can_answer,
        confirm => set_confirm via texts,
        confirm_danger => set_confirm_danger,
        error => set_error,
        error_text => set_error_text,
        digits_wanted => set_digits_wanted,
        scan_offered => set_scan_offered,
        recovery => set_recovery via secret,
        code_link => set_code via qr_image,
        code_text => set_code_text via secret,
        code_left => set_code_left,
        loaded => set_loaded,
        devices => set_devices via |v: &Vec<view::SyncRow>| model(v, row),
        gone => set_gone via |v: &Vec<view::SyncRow>| model(v, row),
    });
}

fn share_row(r: &view::ShareRow) -> ui::ShareRow {
    ui::ShareRow {
        name: s(&r.name),
        original: s(&r.original),
        ticked: r.ticked,
        importable: r.importable,
        duration_s: r.duration_s,
        distance_m: r.distance_m,
        peak_speed: r.peak_speed,
        peak_incline: r.peak_incline,
        name_note: s(&r.name_note),
        name_error: r.name_error,
        note: s(&r.note),
        note_warning: r.note_warning,
    }
}

fn share(w: &ui::AppWindow, n: &view::WorkoutShareView, p: Option<&view::WorkoutShareView>) {
    let g = w.global::<ui::WorkoutShare>();
    sync!(p, n, g {
        enabled => set_enabled,
        selecting => set_selecting,
        ticked => set_ticked via |v: &Vec<bool>| model(v, |b| *b),
        export_label => set_export_label,
        can_export_selected => set_can_export_selected,
        busy => set_busy,
        busy_text => set_busy_text,
        choose_open => set_choose_open,
        choose_files => set_choose_files via |v: &Vec<view::ImportFileRow>| model(v, import_row),
        choose_empty => set_choose_empty,
        review_open => set_review_open,
        review_text => set_review_text,
        rows => set_rows via |v: &Vec<view::ShareRow>| model(v, share_row),
        confirm_text => set_confirm_text,
        can_confirm => set_can_confirm,
        review_zwo => set_review_zwo,
        route_paces => set_route_paces via |v: &Vec<String>| model(v, |t| s(t)),
        route_pace => set_route_pace,
        format_open => set_format_open,
        format_title => set_format_title,
        format_zwo => set_format_zwo,
        format_only_zwo => set_format_only_zwo,
        format_can_zwo => set_format_can_zwo,
        format_note => set_format_note,
        format_can_export => set_format_can_export,
        zwift_race => set_zwift_race,
        zwift_pace => set_zwift_pace,
        zwift_pace_note => set_zwift_pace_note,
        zwift_pace_error => set_zwift_pace_error,
    });
}

fn check(w: &ui::AppWindow, n: &view::CheckView, p: Option<&view::CheckView>) {
    let g = w.global::<ui::Check>();
    sync!(p, n, g {
        enabled => set_enabled,
        open => set_open,
        stage => set_stage,
        device_name => set_device_name,
        sim_profile => set_sim_profile,
        listen_s => set_listen_s,
        progress => set_progress,
        seconds_left => set_seconds_left,
        failure => set_failure,
        verdict => set_verdict,
        verdict_title => set_verdict_title,
        verdict_text => set_verdict_text,
        notes => set_notes via |v: &Vec<String>| model(v, |t| s(t)),
        facts => set_facts via |v: &Vec<view::Fact>| model(v, fact),
        contents => set_contents,
        exporting => set_exporting,
        export_ok => set_export_ok,
        export_message => set_export_message,
        can_test => set_can_test,
        test_plan => set_test_plan via |v: &Vec<String>| model(v, |t| s(t)),
        test_rows => set_test_rows via |v: &Vec<view::TestRow>| model(v, |r| ui::TestRow {
            title: s(&r.title),
            detail: s(&r.detail),
            mark: r.mark.into(),
        }),
        test_rows_note => set_test_rows_note,
        test_step => set_test_step,
        test_step_count => set_test_step_count,
        test_step_title => set_test_step_title,
        test_step_detail => set_test_step_detail,
        test_console => set_test_console,
        test_message => set_test_message,
        test_speed => set_test_speed,
        test_incline => set_test_incline,
        test_link_lost => set_test_link_lost,
        test_stopping => set_test_stopping,
        test_done => set_test_done,
        test_question => set_test_question,
        test_simulated => set_test_simulated,
        test_sim_start => set_test_sim_start,
        test_sim_stop => set_test_sim_stop,
        test_summary => set_test_summary via |v: &Vec<view::Fact>| model(v, fact),
    });
}

fn chart_point(c: &view::ChartPoint) -> ui::ChartPoint {
    ui::ChartPoint {
        t_s: c.t_s,
        speed: c.speed,
        incline: c.incline,
        heart_rate: c.heart_rate,
    }
}

fn chart_marker(m: &view::ChartMarker) -> ui::ChartMarker {
    ui::ChartMarker {
        t_s: m.t_s,
        kind: m.kind.into(),
        label: s(&m.label),
    }
}

fn quick(b: &view::QuickButton) -> ui::QuickButton {
    ui::QuickButton {
        value: b.value,
        label: s(&b.label),
        locked: b.locked,
        state: b.state.into(),
    }
}

fn lap(l: &view::Lap) -> ui::Lap {
    ui::Lap {
        number: l.number,
        auto: l.auto,
        distance_m: l.distance_m,
        time_ms: l.time_ms,
        avg_hr: l.avg_hr,
    }
}

/// Wires every callback of the globals to `send`. Callbacks only forward; the model decides.
pub fn wire(window: &ui::AppWindow, tx: &UnboundedSender<Message>) {
    // Fixed for the build: whether cue sounds can be played at all (cargo feature `sound`).
    window
        .global::<ui::Settings>()
        .set_sound_available(crate::sound::AVAILABLE);
    let send = {
        let tx = tx.clone();
        move |intent: UiIntent| {
            // Fails only after the driver quit; the window is closing then.
            let _ = tx.send(Message::Ui(intent));
        }
    };
    macro_rules! on {
        ($global:ident, $callback:ident, || $intent:expr) => {{
            let send = send.clone();
            window.global::<ui::$global>().$callback(move || send($intent));
        }};
        ($global:ident, $callback:ident, |$($arg:ident),+| $intent:expr) => {{
            let send = send.clone();
            window.global::<ui::$global>().$callback(move |$($arg),+| send($intent));
        }};
    }

    on!(Connection, on_start_scan, || UiIntent::StartScan);
    on!(Connection, on_stop_scan, || UiIntent::StopScan);
    on!(Connection, on_connect, |id| UiIntent::Connect(
        id.to_string()
    ));
    on!(Connection, on_connect_simulator, || {
        UiIntent::ConnectSimulator
    });
    on!(Connection, on_disconnect, |id| UiIntent::Disconnect(
        id.to_string()
    ));
    on!(Connection, on_forget, |id| UiIntent::ForgetDevice(
        id.to_string()
    ));
    on!(Connection, on_request_control, || UiIntent::RequestControl);
    on!(Connection, on_change_incline_offset, |d| {
        UiIntent::ChangeInclineOffset(d)
    });
    on!(Connection, on_set_watch, |on| UiIntent::SwitchFootPod(on));
    on!(Connection, on_watch_retry, || UiIntent::RetryFootPod);

    on!(Run, on_start_free_run, || UiIntent::StartFreeRun);
    on!(Run, on_request_speed, |v| UiIntent::RequestSpeed(v));
    on!(
        Run,
        on_request_speed_delta,
        |v| UiIntent::RequestSpeedDelta(v)
    );
    on!(Run, on_request_incline, |v| UiIntent::RequestIncline(v));
    on!(Run, on_request_incline_delta, |v| {
        UiIntent::RequestInclineDelta(v)
    });
    on!(Run, on_lap, || UiIntent::Lap);
    on!(Run, on_start_belt, || UiIntent::StartBelt);
    on!(Run, on_pause, || UiIntent::Pause);
    on!(Run, on_resume, || UiIntent::Resume);
    on!(Run, on_stop, || UiIntent::Stop);
    on!(Run, on_finish_run, || UiIntent::FinishRun);
    on!(Run, on_discard_run, || UiIntent::DiscardRun);
    on!(Run, on_skip_step, || UiIntent::SkipStep);
    on!(Run, on_map_sized, |width, map, hills| UiIntent::Map(
        MapIntent::Sized(Place::Run, Size { width, map, hills })
    ));
    on!(Run, on_load_map, || UiIntent::Map(MapIntent::LoadPictures));
    on!(Run, on_toggle_whole_route, || UiIntent::Map(
        MapIntent::ToggleWhole
    ));
    on!(Run, on_follow_hills, || UiIntent::FollowHills);
    on!(Run, on_extend_step, |v| UiIntent::ExtendStep(v));
    on!(Run, on_add_rep, || UiIntent::AddRep);
    on!(Run, on_set_today_offset, |v| UiIntent::SetTodayOffset(v));

    on!(Notices, on_confirm_start, || UiIntent::ConfirmStart);
    on!(Notices, on_cancel_start, || UiIntent::CancelStart);
    on!(Notices, on_keep_console_value, || {
        UiIntent::KeepConsoleValue
    });
    on!(Notices, on_back_to_plan, || UiIntent::BackToPlan);
    on!(Notices, on_dismiss_console_override, || {
        UiIntent::DismissConsoleOverride
    });
    on!(Notices, on_retry_link, || UiIntent::RetryLink);
    on!(Notices, on_end_run_and_save, || UiIntent::EndRunAndSave);
    on!(Notices, on_send_and_resume, || UiIntent::SendAndResume);
    on!(Notices, on_keep_belt_as_is, || UiIntent::KeepBeltAsIs);
    on!(Notices, on_dismiss_command_failure, || {
        UiIntent::DismissCommandFailure
    });
    on!(Notices, on_confirm_close, || UiIntent::ConfirmClose);
    on!(Notices, on_dismiss_toast, |id| UiIntent::DismissToast(id));
    on!(Notices, on_hold_toast, |id, held| UiIntent::HoldToast(
        id, held
    ));
    on!(Notices, on_cancel_close, || UiIntent::CancelClose);

    on!(Workouts, on_select, |i| UiIntent::SelectWorkout(i));
    on!(Workouts, on_map_sized, |width, map, hills| UiIntent::Map(
        MapIntent::Sized(Place::Editor, Size { width, map, hills })
    ));
    on!(Workouts, on_row_lit, |row| UiIntent::Map(
        MapIntent::Marked(usize::try_from(row).ok())
    ));
    on!(Workouts, on_load_map, || UiIntent::Map(
        MapIntent::LoadPictures
    ));
    on!(Workouts, on_new_workout, || UiIntent::NewWorkout);
    on!(Workouts, on_show_templates, |on| UiIntent::ShowTemplates(
        on
    ));
    on!(Workouts, on_duplicate, |i| UiIntent::DuplicateWorkout(i));
    on!(Workouts, on_rename, |i, name| UiIntent::RenameWorkout(
        i,
        name.to_string()
    ));
    on!(Workouts, on_delete, |i| UiIntent::DeleteWorkout(i));
    on!(Workouts, on_undo_delete, || UiIntent::UndoDelete);
    on!(Workouts, on_dismiss_undo, || UiIntent::DismissUndo);
    on!(Workouts, on_add_step, || UiIntent::AddStep);
    on!(Workouts, on_add_repeat, || UiIntent::AddRepeat);
    on!(Workouts, on_add_step_to_repeat, |block| {
        UiIntent::AddStepToRepeat(block)
    });
    on!(Workouts, on_add_repeat_to_repeat, |block| {
        UiIntent::AddRepeatToRepeat(block)
    });
    on!(Workouts, on_split_rounds, |block| UiIntent::SplitRounds(
        block
    ));
    on!(Workouts, on_suggest_inclines, || UiIntent::SuggestInclines);
    on!(Workouts, on_remove, |block, step| UiIntent::RemoveRow {
        block,
        step
    });
    on!(Workouts, on_move, |block, step, delta| UiIntent::MoveRow {
        block,
        step,
        delta
    });
    on!(Workouts, on_set_kind, |block, step, kind| {
        UiIntent::SetStepKind {
            block,
            step,
            kind: kind.into(),
        }
    });
    on!(Workouts, on_set_end, |block, step, end| {
        UiIntent::SetStepEnd {
            block,
            step,
            end: end.into(),
        }
    });
    on!(Workouts, on_set_target, |block, step, mode| {
        UiIntent::SetTargetMode {
            block,
            step,
            mode: mode.into(),
        }
    });
    on!(Workouts, on_set_field, |block, step, field, text| {
        UiIntent::SetField {
            block,
            step,
            field: field.into(),
            text: text.to_string(),
        }
    });
    on!(Workouts, on_set_skip_last_recovery, |block, on| {
        UiIntent::SetSkipLastRecovery(block, on)
    });
    on!(Workouts, on_paste_edited, |t| UiIntent::PasteEdited(
        t.to_string()
    ));
    on!(Workouts, on_paste_apply, |t| UiIntent::PasteApply(
        t.to_string()
    ));
    on!(Workouts, on_start_selected, || UiIntent::StartSelected);
    on!(Workouts, on_cancel_wanted, || UiIntent::CancelWantedStart);
    on!(Workouts, on_set_profile_collapsed, |on| {
        UiIntent::SetProfileCollapsed(on)
    });
    on!(Workouts, on_save, || UiIntent::SaveWorkout);
    on!(Workouts, on_discard, || UiIntent::DiscardWorkout);
    on!(Workouts, on_keep_editing, || UiIntent::KeepEditing);
    on!(Workouts, on_leave_editor, || UiIntent::LeaveEditor);
    on!(Workouts, on_leave_to_page, |page| UiIntent::LeaveToPage(
        page.into()
    ));

    on!(History, on_select, |i| UiIntent::SelectRun(i));
    on!(History, on_delete_run, |i| UiIntent::DeleteRun(i));
    on!(History, on_undo_delete, || UiIntent::UndoDeleteRun);
    on!(History, on_dismiss_undo, || UiIntent::DismissRunUndo);
    on!(History, on_delete_all, || UiIntent::DeleteAllRuns);
    on!(History, on_export_run, |format| {
        UiIntent::ExportRun(match format {
            1 => RunFormat::Tcx,
            2 => RunFormat::Own,
            _ => RunFormat::Fit,
        })
    });
    on!(History, on_export_zwo, || {
        UiIntent::WorkoutShare(crate::model::workout_share::ShareIntent::ExportRunZwo)
    });
    on!(History, on_dismiss_export, || UiIntent::DismissRunExport);
    on!(History, on_import_run, || UiIntent::ImportRun);
    on!(History, on_replay_open, || UiIntent::ReplayOpen);
    on!(History, on_replay_close, || UiIntent::ReplayClose);
    on!(History, on_replay_play, |on| UiIntent::ReplayPlay(on));
    on!(History, on_replay_rate, |rate| UiIntent::ReplayRate(rate));
    on!(History, on_replay_rate_step, |step| {
        UiIntent::ReplayRateStep(step)
    });
    on!(History, on_replay_seek, |second| UiIntent::ReplaySeek(
        second
    ));

    on!(YourData, on_export_data, || UiIntent::ExportData);
    on!(YourData, on_import_data, || UiIntent::ImportData);
    on!(YourData, on_confirm_import, || UiIntent::ConfirmImport);
    on!(YourData, on_cancel_import, || UiIntent::CancelImport);
    on!(YourData, on_choose_import, |i| UiIntent::ChooseImport(i));
    on!(YourData, on_cancel_import_choice, || {
        UiIntent::CancelImportChoice
    });

    on!(PhoneTransfer, on_send_to_phone, || UiIntent::SendToPhone);
    on!(PhoneTransfer, on_send_workouts, || UiIntent::SendWorkouts);
    on!(PhoneTransfer, on_send_what, |only| UiIntent::SendWhat(only));
    on!(PhoneTransfer, on_send_pick, |i, on| UiIntent::SendPick(
        i, on
    ));
    on!(PhoneTransfer, on_send_pick_all, |on| UiIntent::SendPickAll(
        on
    ));
    on!(PhoneTransfer, on_make_codes, || UiIntent::MakeCodes);
    on!(PhoneTransfer, on_send_without_workouts, || {
        UiIntent::SendWithoutWorkouts
    });
    on!(PhoneTransfer, on_next_code, || UiIntent::NextCode);
    on!(PhoneTransfer, on_previous_code, || UiIntent::PreviousCode);
    on!(PhoneTransfer, on_turn_codes, |on| UiIntent::TurnCodes(on));
    on!(PhoneTransfer, on_close_send, || UiIntent::CloseSend);
    on!(PhoneTransfer, on_receive_data, || UiIntent::ReceiveData);
    on!(PhoneTransfer, on_scan_codes, || UiIntent::ScanCodes);
    on!(PhoneTransfer, on_open_link, |link| UiIntent::OpenLink(
        crate::transfer::link::LinkText::new(link.as_str())
    ));
    on!(PhoneTransfer, on_close_receive, || UiIntent::CloseReceive);
    {
        use crate::sync::Secret;
        use SyncIntent as S;
        let ask = UiIntent::Sync;
        on!(DataSync, on_open, || ask(S::Open));
        on!(DataSync, on_close, || ask(S::Close));
        on!(DataSync, on_back, || ask(S::Back));
        on!(DataSync, on_scan, || ask(S::Scan));
        on!(
            DataSync,
            on_connect,
            |way, address, code, link, name, password, digits| ask(S::Connect(Form {
                way: way.into(),
                address: address.to_string(),
                code: Secret::new(code.as_str()),
                link: crate::transfer::link::LinkText::new(link.as_str()),
                username: name.to_string(),
                password: Secret::new(password.as_str()),
                digits: Secret::new(digits.as_str()),
            }))
        );
        on!(DataSync, on_again, || ask(S::Again));
        on!(DataSync, on_now, || ask(S::Now));
        on!(DataSync, on_add_device, || ask(S::AddDevice));
        on!(DataSync, on_show_devices, || ask(S::Devices));
        on!(DataSync, on_remove_device, |i| ask(S::RemoveDevice(i)));
        on!(DataSync, on_show_trash, || ask(S::Trash));
        on!(DataSync, on_bring_back, |i| ask(S::BringBack(i)));
        on!(DataSync, on_disconnect, || ask(S::Disconnect));
        on!(DataSync, on_answer, |yes, to| ask(S::Answer(
            yes,
            to.to_string()
        )));
        on!(DataSync, on_answer_confirm, |yes| ask(S::Confirm(yes)));
        on!(DataSync, on_open_page, || ask(S::OpenPage));
    }
    {
        use crate::model::workout_share::ShareIntent as S;
        use crate::model::workout_share::pace::RoutePace;
        use crate::model::workout_share::zwo::PaceEdit;
        use crate::zwo::Race;
        let share = |intent| UiIntent::WorkoutShare(intent);
        on!(WorkoutShare, on_start_selecting, || share(
            S::StartSelecting
        ));
        on!(WorkoutShare, on_cancel_selecting, || share(
            S::CancelSelecting
        ));
        on!(WorkoutShare, on_toggle, |i| share(S::Toggle(i)));
        on!(WorkoutShare, on_export_selected, || share(
            S::ExportSelected
        ));
        on!(WorkoutShare, on_export_one, |i| share(S::ExportOne(i)));
        on!(WorkoutShare, on_import, || share(S::Import));
        on!(WorkoutShare, on_choose, |i| share(S::Choose(i)));
        on!(WorkoutShare, on_cancel_choice, || share(S::CancelChoice));
        on!(WorkoutShare, on_set_ticked, |i, on| share(S::SetTicked(
            i, on
        )));
        on!(WorkoutShare, on_rename, |i, t| share(S::Rename(
            i,
            t.to_string()
        )));
        on!(WorkoutShare, on_confirm, || share(S::Confirm));
        on!(WorkoutShare, on_cancel, || share(S::Cancel));
        on!(WorkoutShare, on_choose_route_pace, |i| share(
            S::SetRoutePace(RoutePace::at(i))
        ));
        on!(WorkoutShare, on_set_zwo, |on| share(S::SetZwo(on)));
        on!(WorkoutShare, on_set_zwift_race, |i| share(S::ZwiftPace(
            PaceEdit::Race(Race::at(i))
        )));
        on!(WorkoutShare, on_step_zwift_pace, |steps| share(
            S::ZwiftPace(PaceEdit::Step(steps))
        ));
        on!(WorkoutShare, on_type_zwift_pace, |t| share(S::ZwiftPace(
            PaceEdit::Typed(t.to_string())
        )));
        on!(WorkoutShare, on_export_format, || share(S::ExportFormat));
        on!(WorkoutShare, on_cancel_format, || share(S::CancelFormat));
        on!(Settings, on_set_zwo_race, |i| UiIntent::ZwoPace(
            PaceEdit::Race(Race::at(i))
        ));
        on!(Settings, on_step_zwo_pace, |steps| UiIntent::ZwoPace(
            PaceEdit::Step(steps)
        ));
        on!(Settings, on_type_zwo_pace, |t| UiIntent::ZwoPace(
            PaceEdit::Typed(t.to_string())
        ));
    }

    // The page's search runs in the UI thread; nothing goes to the model.
    window
        .global::<ui::Settings>()
        .on_search_matches(|query, text| crate::search::matches(&query, &text));
    on!(Settings, on_set_units, |u| UiIntent::SetUnits(u.into()));
    on!(Settings, on_set_auto_lap, |a| UiIntent::SetAutoLap(
        a.into()
    ));
    on!(Settings, on_change_custom_lap, |d| {
        UiIntent::ChangeCustomLap(d)
    });
    on!(Settings, on_set_option, |o, on| UiIntent::SetOption(
        o.into(),
        on
    ));
    on!(Settings, on_change_cap_speed, |d| UiIntent::ChangeCapSpeed(
        d
    ));
    on!(Settings, on_change_cap_incline, |d| {
        UiIntent::ChangeCapIncline(d)
    });
    on!(Settings, on_set_incline_step_preset, |i| {
        UiIntent::SetInclineStepPreset(i)
    });
    on!(Settings, on_change_incline_step, |d| {
        UiIntent::ChangeInclineStep(d)
    });
    on!(Settings, on_set_ramp_preset, |i| UiIntent::SetRampPreset(i));
    on!(Settings, on_set_voice_message, |i, on| {
        UiIntent::SetVoiceMessage(i, on)
    });
    on!(Settings, on_confirm_mute, || UiIntent::ConfirmMute);
    on!(Settings, on_keep_cue, || UiIntent::KeepCue);
    on!(Settings, on_change_ramp_rate, |d| UiIntent::ChangeRampRate(
        d
    ));
    on!(Settings, on_change_gentle_stop_speed, |d| {
        UiIntent::ChangeGentleStopSpeed(d)
    });
    on!(Settings, on_set_density, |d| UiIntent::SetDensity(d.into()));
    on!(Settings, on_set_volume, |v| UiIntent::SetVolume(v.into()));
    on!(Settings, on_test_sound, || UiIntent::TestSound);
    on!(Settings, on_set_voice, |i| UiIntent::SetVoice(i));
    on!(Settings, on_voice_action_clicked, || UiIntent::VoiceAction);
    on!(Settings, on_test_voice, || UiIntent::TestVoice);
    on!(Settings, on_change_hr_max, |d| UiIntent::ChangeHrMax(d));
    on!(Settings, on_change_hr_zone_upper, |zone, d| {
        UiIntent::ChangeHrZoneUpper(zone, d)
    });
    on!(Settings, on_reset_hr_zones, || UiIntent::ResetHrZones);
    on!(Settings, on_pace_zone, |action, index, delta, text| {
        UiIntent::PaceZone(action.into(), index, delta, text.to_string())
    });
    on!(Settings, on_type_value, |kind, zone, text| {
        UiIntent::TypeValue(typed_target(kind, zone), text.to_string())
    });
    on!(Settings, on_set_feature, |k, on| UiIntent::SetFeature(
        k.to_string(),
        on
    ));

    on!(Run, on_quick_speed, |v| UiIntent::QuickSpeed(v));
    on!(Run, on_quick_incline, |v| UiIntent::QuickIncline(v));
    on!(Settings, on_quick_select, |a, i| UiIntent::QuickSelect(
        a.into(),
        i
    ));
    on!(Settings, on_quick_step, |a, d| UiIntent::QuickEdit(
        a.into(),
        QuickEdit::Step(d)
    ));
    on!(Settings, on_quick_add, |a| UiIntent::QuickEdit(
        a.into(),
        QuickEdit::Add
    ));
    on!(Settings, on_quick_remove, |a| UiIntent::QuickEdit(
        a.into(),
        QuickEdit::Remove
    ));
    on!(Settings, on_quick_reset, |a| UiIntent::QuickEdit(
        a.into(),
        QuickEdit::Reset
    ));

    on!(Check, on_check_device, |id| UiIntent::CheckDevice(
        id.to_string()
    ));
    on!(Check, on_cancel, || UiIntent::CancelCheck);
    on!(Check, on_close, || UiIntent::CloseCheck);
    on!(Check, on_export_report, || UiIntent::ExportCheck);
    on!(Check, on_start_control_test, || UiIntent::StartControlTest);
    on!(Check, on_answer_control_test, |yes| {
        UiIntent::AnswerControlTest(yes)
    });
    on!(Check, on_allow_despite_refusal, |on| {
        UiIntent::AllowDespiteRefusal(on)
    });
    on!(Check, on_confirm_control_test, || {
        UiIntent::ConfirmControlTest
    });
    on!(Check, on_cancel_control_test, || {
        UiIntent::CancelControlTest
    });
    on!(Check, on_set_sim_profile, |i| UiIntent::SetCheckProfile(i));

    on!(Troubleshooting, on_export_debug, || UiIntent::ExportDebug);

    on!(Updates, on_set_enabled, |on| UiIntent::SetCheckUpdates(on));
    on!(Updates, on_check_now, || UiIntent::CheckForUpdates);
    on!(Updates, on_open_page, || UiIntent::OpenReleasePage);
    on!(Updates, on_open_discord, || UiIntent::OpenDiscord);
    on!(Updates, on_update_now, || UiIntent::UpdateNow);
    on!(SafetyNotice, on_agree_clicked, || {
        UiIntent::AgreeSafetyNotice
    });
    // The same request as the window's close button: with no run open the window closes.
    on!(SafetyNotice, on_quit_clicked, || UiIntent::CloseRequested);

    on!(SimConsole, on_start_belt, || UiIntent::Sim(
        SimOp::StartBelt
    ));
    on!(SimConsole, on_stop_belt, || UiIntent::Sim(SimOp::StopBelt));
    on!(SimConsole, on_change_speed, |d| UiIntent::Sim(
        SimOp::ChangeSpeed(d)
    ));
    on!(SimConsole, on_change_incline, |d| UiIntent::Sim(
        SimOp::ChangeIncline(d)
    ));
    on!(SimConsole, on_pull_key, || UiIntent::Sim(SimOp::PullKey));
    on!(SimConsole, on_insert_key, || UiIntent::Sim(
        SimOp::InsertKey
    ));
    on!(SimConsole, on_drop_link, || UiIntent::Sim(SimOp::DropLink));
    on!(SimConsole, on_restore_link, || UiIntent::Sim(
        SimOp::RestoreLink
    ));
    on!(SimConsole, on_set_sensor_contact, |on| UiIntent::Sim(
        SimOp::SensorContact(on)
    ));
    on!(SimConsole, on_set_sensor_in_range, |on| UiIntent::Sim(
        SimOp::SensorInRange(on)
    ));
}
