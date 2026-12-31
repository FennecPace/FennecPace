//! The view-state: plain data that maps 1:1 onto the Slint globals in `ui/globals.slint`.
//!
//! Numbers use the host units of `ui/types.slint` (speed 0.01 km/h, incline 0.1 %, metres,
//! seconds, lap times in ms) as `i32`, the Slint `int`. Conversions saturate.

use super::types::{AutoLapChoice, Density, Units, Volume};

/// `ScanState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScanState {
    /// Not scanning.
    #[default]
    Idle,
    /// Scanning.
    Scanning,
}

/// `DeviceKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeviceKind {
    /// A treadmill.
    #[default]
    Treadmill,
    /// A heart-rate sensor: strap, arm band, or a watch that broadcasts heart rate.
    HeartRate,
}

/// `DeviceStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeviceStatus {
    /// Can be connected.
    #[default]
    Available,
    /// Connecting.
    Connecting,
    /// Connected without control.
    Connected,
    /// Connected with control.
    InControl,
    /// The last attempt failed.
    Failed,
    /// The treadmill of an active run is reconnecting: as `Connecting`, but the card offers no
    /// Cancel (the run needs the link for Stop and its data).
    Reconnecting,
}

/// `LinkState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkState {
    /// No treadmill.
    #[default]
    Disconnected,
    /// Connecting.
    Connecting,
    /// Connected, no control.
    Connected,
    /// Connected and in control.
    InControl,
    /// The link dropped; reconnecting.
    Lost,
}

/// `Support`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Support {
    /// Not known yet.
    #[default]
    Unknown,
    /// Yes.
    Yes,
    /// No.
    No,
}

/// `ControlResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlResult {
    /// Not asked.
    #[default]
    NotRequested,
    /// Waiting for the answer.
    Pending,
    /// Granted.
    Granted,
    /// Refused.
    Refused,
    /// No answer.
    TimedOut,
}

/// `RunMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunMode {
    /// No run.
    #[default]
    None,
    /// Free run.
    Free,
    /// Workout.
    Workout,
}

/// `RunPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunPhase {
    /// The belt is not running.
    #[default]
    WaitingForBelt,
    /// Running.
    Running,
    /// Paused.
    Paused,
}

/// `SpeedNote`: a short state of the belt speed next to the measured speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpeedNote {
    /// Nothing to say.
    #[default]
    None,
    /// Speeding up for the next step (ramp lead).
    SpeedingUp,
    /// The belt just reached the speed it was rising to.
    AtSpeed,
}

/// `StepKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StepKind {
    /// Warm-up.
    Warmup,
    /// Work.
    #[default]
    Work,
    /// Recovery.
    Recover,
    /// Cool-down.
    Cooldown,
    /// Other.
    Other,
}

/// `StepEnd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StepEnd {
    /// By time.
    #[default]
    Time,
    /// By distance.
    Distance,
    /// Until skipped.
    Open,
}

/// `StepState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StepState {
    /// Done.
    Done,
    /// Current.
    Current,
    /// Still to come.
    #[default]
    Upcoming,
}

/// `TargetKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetKind {
    /// Speed.
    #[default]
    Speed,
    /// Incline.
    Incline,
}

/// `TargetMode`: how a step's target is given in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetMode {
    /// A pace.
    Pace,
    /// A belt speed.
    Speed,
    /// Keep the belt speed.
    #[default]
    Keep,
    /// A named pace.
    Named,
    /// A pace zone.
    Zone,
    /// No target: walking speed, then the runner's own.
    NoTarget,
}

/// `EditorRowKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditorRowKind {
    /// A step.
    #[default]
    Step,
    /// The header of a repeat group.
    Repeat,
}

/// `EditorField`: which text field an edit refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditorField {
    /// When the step ends.
    End,
    /// Pace or speed.
    Target,
    /// Incline.
    Incline,
    /// Note.
    Note,
    /// Rounds of a repeat group.
    RepeatCount,
    /// The pace zone of a step that asks for one: the zone's position in the zone list.
    Zone,
}

/// `ChartMarkerKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartMarkerKind {
    /// End of a lap.
    #[default]
    Lap,
    /// Start of a workout step.
    Step,
}

/// `ToastTone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastTone {
    /// Information.
    #[default]
    Info,
    /// Something did not go as asked.
    Warning,
}

/// `Page`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    /// Devices.
    #[default]
    Devices,
    /// Workouts.
    Workouts,
    /// History.
    History,
    /// Settings.
    Settings,
}

/// `Device`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Device {
    /// Host key.
    pub id: String,
    /// Name.
    pub name: String,
    /// Second line.
    pub detail: String,
    /// Kind.
    pub kind: DeviceKind,
    /// Status.
    pub status: DeviceStatus,
    /// A simulated device: listed apart from what a scan found.
    pub simulated: bool,
    /// A saved device (connected before): it can be forgotten.
    pub saved: bool,
}

/// `Capabilities`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `Capabilities` in ui/types.slint"
)]
pub struct Capabilities {
    pub known: bool,
    pub data: Support,
    pub speed_target: Support,
    pub incline_target: Support,
    pub start_stop: Support,
    pub status_events: Support,
    pub speed_min: i32,
    pub speed_max: i32,
    pub speed_step: i32,
    pub incline_min: i32,
    pub incline_max: i32,
    pub incline_step: i32,
    pub firmware: String,
}

/// The `Connection` global.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `Connection` global")]
pub struct ConnectionView {
    pub scan_state: ScanState,
    /// Shown when the device list is empty, e.g. "Bluetooth is off". Empty: the default text.
    pub scan_message: String,
    pub devices: Vec<Device>,
    /// Whether the list holds a real treadmill, a real heart-rate sensor.
    pub has_treadmill: bool,
    pub has_sensor: bool,
    /// Feature `heart-rate-sensor`: the Devices page lists heart-rate sensors.
    pub hr_sensors_enabled: bool,
    pub simulator_enabled: bool,
    pub simulator_status: DeviceStatus,
    pub link: LinkState,
    pub treadmill_name: String,
    pub heart_rate: i32,
    /// Where `heart_rate` comes from in plain words ("chest strap", "treadmill"); empty without
    /// a value.
    pub heart_rate_source: String,
    pub capabilities: Capabilities,
    /// What the saved treadmill used last reported at its last connection: shown, marked as
    /// such, while `capabilities` is not known. `known` false: nothing stored.
    pub last_machine: Capabilities,
    /// One sentence on it for the Devices page: its name, that the facts are from its last
    /// connection, what it answered on control, and that they are not live. Empty when
    /// nothing is stored.
    pub last_machine_note: String,
    pub control_result: ControlResult,
    /// Commands to the connected treadmill although it refuses control.
    pub despite_refusal: DespiteRefusal,
    /// The real incline of the treadmill at 0 %, 0.1 %, and whether it can be changed now.
    pub incline_offset: i32,
    /// How far one press of + or − moves the incline, 0.1 %.
    pub incline_press: i32,
    pub incline_offset_room: StepRoom,
    pub incline_offset_open: bool,
    /// Feature `foot-pod`: the Watch section.
    pub watch: super::foot_pod::WatchView,
}

/// `DespiteRefusal`: commands to a treadmill that refuses control and obeyed in a control test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DespiteRefusal {
    /// Not a question: control is granted, or the treadmill was not seen to obey without it.
    #[default]
    No,
    /// It obeyed in the test; the user has not allowed it.
    Offered,
    /// The user allowed it.
    Allowed,
}

/// `Telemetry`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `Telemetry` in ui/types.slint")]
pub struct Telemetry {
    pub live: bool,
    pub data_age_s: i32,
    pub speed: i32,
    pub incline: i32,
    pub distance_m: i32,
    pub elapsed_s: i32,
    pub heart_rate: i32,
    /// Zone of `heart_rate`, 1 to 5; 0 = none (no reading, below zone 1, or zones off).
    pub hr_zone: i32,
    pub kcal: i32,
    pub climb_m: i32,
    pub lap_number: i32,
    pub lap_distance_m: i32,
    pub lap_elapsed_s: i32,
}

/// `Targets`: only what the machine accepted is shown as set (safety rule: the UI
/// never shows a target the machine did not accept).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `Targets` in ui/types.slint")]
pub struct Targets {
    pub speed: i32,
    pub speed_accepted: bool,
    pub incline: i32,
    pub incline_accepted: bool,
    pub speed_pending: bool,
    pub speed_requested: i32,
    pub incline_pending: bool,
    pub incline_requested: i32,
}

/// `QuickButton`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `QuickButton` in ui/types.slint")]
pub struct QuickButton {
    pub value: i32,
    pub label: String,
    pub locked: bool,
    pub state: QuickState,
}

/// `QuickState`: what a quick button says about the target the belt controller is heading
/// for. Taken from the controller's targets, never from the tap alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuickState {
    /// Not the target.
    #[default]
    None,
    /// The belt is heading for this value (the clamped goal), not there yet.
    Requested,
    /// The goal is reached: the machine accepted it and the measured value is there.
    Reached,
}

/// `Lap`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `Lap` in ui/types.slint")]
pub struct Lap {
    pub number: i32,
    pub auto: bool,
    pub distance_m: i32,
    pub time_ms: i32,
    pub avg_hr: i32,
}

/// `LapFlash`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `LapFlash` in ui/types.slint")]
pub struct LapFlash {
    pub serial: i32,
    pub number: i32,
    pub distance_m: i32,
    pub time_ms: i32,
    pub avg_hr: i32,
}

/// `WorkoutProgress`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `WorkoutProgress` in ui/types.slint"
)]
pub struct WorkoutProgress {
    pub name: String,
    pub step_index: i32,
    pub step_count: i32,
    pub step_end: StepEnd,
    pub step_remaining_s: i32,
    pub step_total_s: i32,
    pub step_remaining_m: i32,
    pub step_total_m: i32,
    pub total_elapsed_s: i32,
    pub total_s: i32,
    pub today_offset_s: i32,
    pub timer_paused: bool,
    pub in_repeat: bool,
    pub target_overridden: bool,
}

/// `RunStep`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `RunStep` in ui/types.slint")]
pub struct RunStep {
    pub kind: StepKind,
    pub end: StepEnd,
    pub duration_s: i32,
    pub distance_m: i32,
    pub speed: i32,
    pub incline: i32,
    pub no_target: bool,
    pub state: StepState,
    pub speed_held: bool,
    pub held_speed: i32,
    pub incline_held: bool,
    pub held_incline: i32,
}

/// The `Run` global.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `Run` global")]
pub struct RunView {
    pub mode: RunMode,
    pub phase: RunPhase,
    pub telemetry: Telemetry,
    pub targets: Targets,
    /// The app can write speed targets to this machine now. When `false` the run screen shows
    /// speed as console-only.
    pub speed_writable: bool,
    /// As `speed_writable`, for incline.
    pub incline_writable: bool,
    /// The speed target is as high as the limits allow: a step up would change nothing.
    pub speed_at_limit: bool,
    /// As `speed_at_limit`, for incline.
    pub incline_at_limit: bool,
    pub quick_speeds: Vec<QuickButton>,
    pub quick_inclines: Vec<QuickButton>,
    pub laps: Vec<Lap>,
    pub lap_flash: LapFlash,
    pub workout: WorkoutProgress,
    pub steps: Vec<RunStep>,
    pub route: RouteView,
    /// A Stop is latched: it is sent as soon as the treadmill can be reached again.
    pub stop_latched: bool,
    /// A Stop the user asked for is being carried out: the belt slows down first, or the
    /// machine was told to stop. The run ends when the belt stands.
    pub stopping: bool,
    /// While the run waits for the belt: the app can ask the treadmill to start it.
    pub can_start: bool,
    /// Start was asked for and the belt does not move yet.
    pub starting: bool,
    /// The summary of the run that just ended. While it is `visible` no run is open (`mode`
    /// is [`RunMode::None`]) and nothing is sent to the belt.
    pub finished: FinishedView,
    /// Ramp rate of the belt controller in force, 0.01 km/h per second.
    pub ramp_rate: i32,
    /// Measured values of the run so far, downsampled, oldest first.
    pub chart: Vec<ChartPoint>,
    /// Some chart point has a heart-rate reading.
    pub chart_has_hr: bool,
    /// Lap and step markers on the chart, oldest first.
    pub chart_markers: Vec<ChartMarker>,
    /// Countdown second before the step changes (3, 2, 1); 0 when not counting down.
    pub countdown: i32,
    /// Short state of the speed.
    pub speed_note: SpeedNote,
}

/// `ChartPoint`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `ChartPoint` in ui/types.slint")]
pub struct ChartPoint {
    pub t_s: i32,
    pub speed: i32,
    pub incline: i32,
    pub heart_rate: i32,
}

/// `ChartMarker`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `ChartMarker` in ui/types.slint")]
pub struct ChartMarker {
    pub t_s: i32,
    pub kind: ChartMarkerKind,
    pub label: String,
}

/// `Toast`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `Toast` in ui/types.slint")]
pub struct Toast {
    pub id: i32,
    pub title: String,
    pub message: String,
    pub tone: ToastTone,
}

/// `StartConfirm`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `StartConfirm` in ui/types.slint"
)]
pub struct StartConfirm {
    pub visible: bool,
    pub workout_name: String,
    pub belt_speed: i32,
    pub belt_incline: i32,
    pub first_speed: i32,
    pub first_incline: i32,
    /// The first step's length, as [`RunStep`] says it: `first_distance_m` for a distance
    /// step, neither for an open one.
    pub first_end: StepEnd,
    pub first_duration_s: i32,
    pub first_distance_m: i32,
    pub peak_speed: i32,
    pub peak_incline: i32,
    pub cap_speed: i32,
    pub cap_incline: i32,
    pub today_offset_s: i32,
    /// A step asks for more than the user's limits. It marks the figure; Start stays on.
    pub over_cap: bool,
    /// Says where steps above the user's limit or the machine's maximum are held; empty when
    /// every step runs as written.
    pub held_note: String,
}

/// `ConsoleOverride`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `ConsoleOverride` in ui/types.slint"
)]
pub struct ConsoleOverride {
    pub visible: bool,
    pub target: TargetKind,
    pub console_value: i32,
    pub plan_value: i32,
    /// The step plans a value for this axis: "back to plan" can be offered.
    pub has_plan: bool,
    /// The other axis was changed too: the same three values for it.
    pub has_other: bool,
    pub other_value: i32,
    pub other_plan: i32,
    pub other_has_plan: bool,
    pub in_workout: bool,
}

/// `LinkLost`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `LinkLost` in ui/types.slint")]
pub struct LinkLost {
    pub visible: bool,
    pub attempt: i32,
    pub data_age_s: i32,
}

/// `PendingWrite`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `PendingWrite` in ui/types.slint"
)]
pub struct PendingWrite {
    pub target: TargetKind,
    pub from: i32,
    pub to: i32,
}

/// `ReconnectConfirm`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `ReconnectConfirm` in ui/types.slint"
)]
pub struct ReconnectConfirm {
    pub visible: bool,
    pub belt_speed: i32,
    pub belt_incline: i32,
    pub step_number: i32,
    pub step_speed: i32,
    pub step_incline: i32,
    /// What is left of the step: `step_remaining_m` in a distance step, neither in an open one.
    pub step_end: StepEnd,
    pub step_remaining_s: i32,
    pub step_remaining_m: i32,
    pub writes: Vec<PendingWrite>,
    /// The "belt stopped" form, shown outside a run: a Stop held during the link loss was
    /// carried out, and the sheet only offers to set the deck level.
    pub stopped: bool,
    /// In that form: the machine has said where the deck is (`belt_incline`).
    pub deck_known: bool,
}

/// `CommandFailure`, also used for other notices about commands (clamps, console prompts).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `CommandFailure` in ui/types.slint"
)]
pub struct CommandFailure {
    pub visible: bool,
    /// Banner title; empty shows the UI's default "Command not accepted".
    pub title: String,
    pub message: String,
}

/// `CloseAsk`: what the close sheet asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloseAsk {
    /// End the run (stop the belt), then quit.
    #[default]
    StopAndQuit,
    /// Nothing can be sent; the first of two confirmations.
    NothingSent,
    /// Nothing can be sent; the second confirmation quits.
    QuitAnyway,
}

/// `CloseConfirm`: the close sheet and the "closing" notice.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CloseConfirm {
    /// The sheet is open.
    pub visible: bool,
    /// What it asks.
    pub ask: CloseAsk,
    /// Nothing can be sent because the link is down (otherwise: the machine takes nothing).
    pub link_down: bool,
    /// The machine is known to have no Stop: the app can only slow the belt.
    pub slows_only: bool,
    /// The stop ramps down to a walk first.
    pub gentle: bool,
    /// Confirmed: the stop sequence runs and the window closes after it.
    pub stopping: bool,
}

/// The `Notices` global.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `Notices` global")]
pub struct NoticesView {
    pub start_confirm: StartConfirm,
    pub console_override: ConsoleOverride,
    pub link_lost: LinkLost,
    pub reconnect: ReconnectConfirm,
    pub command_failure: CommandFailure,
    pub close: CloseConfirm,
    /// Informational toasts, newest last; shown outside runs too.
    pub toasts: Vec<Toast>,
    /// The last informational notices of the session, newest first.
    pub recent: Vec<Toast>,
}

/// `ProfileBar`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `ProfileBar` in ui/types.slint")]
pub struct ProfileBar {
    pub weight: i32,
    pub start: i32,
    pub speed: i32,
    pub incline: i32,
    pub keeps_incline: bool,
    pub kind: StepKind,
    pub open: bool,
    pub row: i32,
    pub block: i32,
    pub rounds: i32,
    pub group_weight: i32,
    pub outer_block: i32,
    pub outer_rounds: i32,
    pub outer_weight: i32,
    pub levels: i32,
    pub step_weight: i32,
    /// Not in the UI: which piece of its step the bar is, from 0 (a step on hills is drawn in
    /// several).
    pub piece: i32,
}

/// A picture of the map: where it lies on the map, pixels, and its file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `MapTile` in ui/types.slint")]
pub struct MapTile {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub file: std::path::PathBuf,
}

/// `MapSpot`: a place on the map, pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `MapSpot` in ui/types.slint")]
pub struct MapSpot {
    pub x: i32,
    pub y: i32,
}

/// `RouteView`: the map of a route and its hills.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `RouteView` in ui/types.slint")]
pub struct RouteView {
    pub visible: bool,
    /// The map's pictures, in a property of their own in the UI.
    pub tiles: Vec<MapTile>,
    pub line: String,
    pub done: String,
    pub part: String,
    pub hills_part: MapSpot,
    pub start: MapSpot,
    pub end: MapSpot,
    pub on_way: bool,
    pub here: MapSpot,
    pub here_m: i32,
    pub length_m: i32,
    pub climb_m: i32,
    pub has_hills: bool,
    pub hills: String,
    pub hills_here: i32,
    pub whole: bool,
    pub can_load: bool,
    pub held: bool,
    pub note: String,
}

/// `WorkoutSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `WorkoutSummary` in ui/types.slint"
)]
pub struct WorkoutSummary {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub duration_s: i32,
    pub distance_m: i32,
    pub peak_speed: i32,
    pub peak_incline: i32,
    pub low_incline: i32,
    pub over_cap: bool,
    pub over_text: String,
    /// Steps of the plan, repeats written out.
    pub steps: i32,
    pub profile: Vec<ProfileBar>,
    /// The heading a template is listed under; "" for a workout of the user's own.
    pub group: String,
    /// A template's session in one line; "" for a workout of the user's own.
    pub description: String,
}

/// `EditorRow`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `EditorRow` in ui/types.slint")]
pub struct EditorRow {
    pub kind: EditorRowKind,
    pub block: i32,
    pub step: i32,
    pub in_repeat: bool,
    pub in_outer: bool,
    pub outer: bool,
    pub step_kind: StepKind,
    pub end: StepEnd,
    pub end_text: String,
    pub target: TargetMode,
    pub target_text: String,
    pub belt_speed: i32,
    pub belt_pace_s: i32,
    pub incline_text: String,
    pub hills: bool,
    pub hills_text: String,
    pub note: String,
    pub repeat_count: i32,
    pub skip_last_recovery: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub error: String,
    pub over_cap: bool,
    pub over_text: String,
    pub speed_over: bool,
    pub incline_over: bool,
    /// For a step that asks for a pace zone: the zone's position in
    /// [`WorkoutsView::zone_names`], or -1 when the zone no longer exists.
    pub zone_index: i32,
    /// The step asks for a zone that no longer exists and runs at the speed it last had.
    pub zone_removed: bool,
}

/// The `Workouts` global.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `Workouts` global")]
pub struct WorkoutsView {
    pub route: RouteView,
    pub workouts: Vec<WorkoutSummary>,
    pub templates_shown: bool,
    pub selected_index: i32,
    pub selected_builtin: bool,
    pub selected_name: String,
    /// The workout that waits for a treadmill (Start was pressed without one); empty: none.
    pub wanted_name: String,
    pub editor_rows: Vec<EditorRow>,
    pub selected_duration_s: i32,
    pub selected_distance_m: i32,
    pub selected_peak_speed: i32,
    pub selected_within_limits: bool,
    pub cap_message: String,
    pub can_start: bool,
    /// The names of the pace zones a step can ask for, in list order.
    pub zone_names: Vec<String>,
    /// The pace range of each zone in [`Self::zone_names`], in the user's units
    /// ("6:00–7:00 /km"), as on the Pace tab.
    pub zone_ranges: Vec<String>,
    pub name_error: String,
    pub shorthand: String,
    pub paste_error: String,
    pub undo_text: String,
    pub profile_collapsed: bool,
    pub dirty: bool,
    pub can_save: bool,
    pub selected_new: bool,
    pub save_error: String,
    pub leave_prompt: LeavePrompt,
    pub editor_closed: i32,
}

pub use super::workouts::LeavePrompt;

/// `RunSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `RunSummary` in ui/types.slint")]
pub struct RunSummary {
    pub id: String,
    pub date: String,
    pub name: String,
    pub distance_m: i32,
    pub duration_s: i32,
    pub avg_hr: i32,
    pub note: String,
    pub simulated: bool,
    /// Read from a run file, not recorded here.
    pub imported: bool,
}

/// `RunFinished`: the summary of the run that just ended.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FinishedView {
    /// The summary is on screen: a run ended and was saved, and the user has not finished
    /// or discarded it yet.
    pub visible: bool,
    /// The run was a workout.
    pub workout: bool,
    /// The machine has not said that the belt stands: warn.
    pub belt_may_move: bool,
    /// The run's figures, laps and chart: what the History shows for it.
    pub detail: RunDetail,
}

/// `RunDetail`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `RunDetail` in ui/types.slint")]
pub struct RunDetail {
    pub title: String,
    pub distance_m: i32,
    pub duration_s: i32,
    /// Wall-clock time from opening the run to its end, pauses included.
    pub elapsed_s: i32,
    pub avg_hr: i32,
    pub max_hr: i32,
    pub kcal: i32,
    pub climb_m: i32,
    pub laps: Vec<Lap>,
    pub chart: Vec<ChartPoint>,
    pub markers: Vec<ChartMarker>,
    pub max_speed: i32,
    pub max_incline: i32,
    pub zone_times: Vec<ZoneTime>,
    pub loading: bool,
    /// The plan of the run as the editor's chart draws it; empty for a free run and for a run
    /// saved before plans were kept.
    pub plan: Vec<ProfileBar>,
    /// Fastest planned belt speed, 0.01 km/h.
    pub plan_peak: i32,
    /// How far the run got in the plan, "" without one.
    pub plan_note: String,
}

/// `ZoneTime`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `ZoneTime` in ui/types.slint")]
pub struct ZoneTime {
    pub number: i32,
    pub name: String,
    pub low: i32,
    pub high: i32,
    pub time_s: i32,
    /// Share of the time with a heart-rate reading, 0.1 %.
    pub share: i32,
}

/// `PaceZoneRow`: one pace zone on the Pace tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PaceZoneRow {
    /// The zone's name.
    pub name: String,
    /// A built-in zone (cannot be deleted, can be reset).
    pub builtin: bool,
    /// The slow end as the stepper shows it, in the display unit: "7:00".
    pub slow: String,
    /// The fast end likewise.
    pub fast: String,
    /// "6:00–7:00 /km".
    pub range: String,
    /// "10.0–8.6 km/h".
    pub speeds: String,
    /// What a step in this zone runs at, 0.01 km/h.
    pub mid_speed: i32,
    /// A built-in zone that differs from the default table.
    pub can_reset: bool,
    /// The range the threshold pace suggests, without the unit: "3:50–4:10"; "" without a
    /// suggestion.
    pub suggested: String,
    /// The suggested range's speeds, as `speeds`; "" without a suggestion.
    pub suggested_speeds: String,
    /// The suggestion differs from the zone's range.
    pub changes: bool,
}

/// `HrSuggestion`: one heart-rate zone as it is and as the threshold heart rate suggests it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HrSuggestion {
    /// "Z4 Threshold".
    pub name: String,
    /// "152–170 bpm".
    pub current: String,
    /// "168–186 bpm".
    pub suggested: String,
}

/// `HrZone`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `HrZone` in ui/types.slint")]
pub struct HrZone {
    pub number: i32,
    pub name: String,
    pub low: i32,
    pub high: i32,
}

/// The `History` global.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `History` global")]
pub struct HistoryView {
    pub runs: Vec<RunSummary>,
    pub selected_index: i32,
    pub detail: RunDetail,
    pub undo_text: String,
    /// A run export is under way.
    pub export_busy: bool,
    pub export_ok: bool,
    /// Where the exported file went, or why there is none; "" before an export.
    pub export_message: String,
    /// The selected run can go into a `.zwo` file.
    pub can_export_zwo: bool,
    pub replay: ReplayView,
}

/// `ReplayView`: the replay of the selected run, the recorded values at its moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `ReplayView` in ui/types.slint")]
pub struct ReplayView {
    pub open: bool,
    pub playing: bool,
    /// Speed in hundredths, 100 = real time.
    pub rate: i32,
    /// The moment shown, milliseconds of active time.
    pub at_ms: i32,
    /// End of the recording, seconds.
    pub end_s: i32,
    pub distance_m: i32,
    /// 0.01 km/h.
    pub speed: i32,
    /// 0.1 %.
    pub incline: i32,
    /// bpm, 0 = none.
    pub hr: i32,
    pub step: ReplayStep,
    /// Where "previous" and "next" jump to: seconds of the run.
    pub previous_s: i32,
    pub next_s: i32,
}

/// `ReplayStep`: the plan's step at the replay's moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `ReplayStep` in ui/types.slint")]
pub struct ReplayStep {
    /// From 1; 0 = no plan.
    pub number: i32,
    pub count: i32,
    pub kind: StepKind,
    /// Target, 0.01 km/h; 0 = keeps the speed.
    pub speed: i32,
    pub left_s: i32,
    /// Share of the step that is over, 0 to 1000.
    pub done: i32,
    /// The bar of the plan's chart it is in, and the share of that bar that is over.
    pub bar: i32,
    pub bar_done: i32,
}

/// `FeatureFlag`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `FeatureFlag` in ui/types.slint")]
pub struct FeatureFlag {
    pub key: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
}

/// `VoiceMessage`: one voice cue category in Settings, in `VoiceCategory::ALL` order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror `VoiceMessage` in ui/types.slint"
)]
pub struct VoiceMessage {
    pub title: String,
    pub description: String,
    pub on: bool,
}

/// `StepRoom`: whether a stepper's value can go down and up from where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `StepRoom` in ui/types.slint")]
pub struct StepRoom {
    pub lower: bool,
    pub raise: bool,
}

impl StepRoom {
    /// The room of `value` inside `range`, both ends included.
    #[must_use]
    pub fn of<T: PartialOrd>(value: &T, range: &(T, T)) -> Self {
        Self {
            lower: *value > range.0,
            raise: *value < range.1,
        }
    }
}

/// The `Settings` global.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `Settings` global")]
pub struct SettingsView {
    pub units: Units,
    pub auto_lap: AutoLapChoice,
    pub auto_lap_custom_m: i32,
    pub auto_lap_room: StepRoom,
    pub lap_sound: bool,
    pub auto_lap_in_workouts: bool,
    pub countdown_beeps: bool,
    pub sounds: bool,
    pub volume: Volume,
    pub voice_cues: bool,
    pub keep_screen_on: bool,
    /// "Pin the app during a run"; shown where the platform can.
    pub pin_app: bool,
    pub gentle_stop: bool,
    /// The speed the gentle stop slows to, 0.01 km/h, and whether it can go down / up.
    pub gentle_stop_speed: i32,
    pub gentle_stop_room: StepRoom,
    /// "Ramp lead" on the Treadmill tab of Settings.
    pub ramp_lead: bool,
    pub export_fit_on_finish: bool,
    /// `.zwo` workout files are switched on, and the race pace they count in: the place of the race
    /// in `Race::ALL`, and the pace set for it ("": not set).
    pub zwo_workouts: bool,
    pub map_pictures: bool,
    pub zwo_race: i32,
    pub zwo_pace: String,
    pub density: Density,
    pub cap_speed: i32,
    pub cap_speed_room: StepRoom,
    pub cap_incline: i32,
    pub cap_incline_room: StepRoom,
    /// How far one press moves the incline, 0.1 %, and its place in `INCLINE_STEP_PRESETS`; -1
    /// for a custom step.
    pub incline_step: i32,
    pub incline_step_preset: i32,
    pub incline_step_room: StepRoom,
    pub hr_max_room: StepRoom,
    pub threshold_hr_room: StepRoom,
    pub ramp_rate: i32,
    /// Place of the ramp rate in `RampPreset::ALL`; -1 for a custom rate (a rate equal to a
    /// preset is that preset).
    pub ramp_preset: i32,
    /// The experimental features: the "Experimental" section, off by default.
    pub features: Vec<FeatureFlag>,
    /// The developer-only experiments ("Developer" section): the simulated treadmill.
    pub developer_features: Vec<FeatureFlag>,
    /// "Check my treadmill" (preview feature `machine-check`) is on.
    pub machine_check: bool,
    /// The setting "Heart-rate sensors".
    pub heart_rate_sensors: bool,
    /// The setting "Heart-rate zones" as switched; in use only with sensors on.
    pub heart_rate_zones: bool,
    /// Heart-rate zones are in use (both switches on): the zone editor, run and history
    /// show them.
    pub hr_zones_enabled: bool,
    pub hr_max: i32,
    /// Always five, lowest first.
    pub hr_zones: Vec<HrZone>,
    /// The feature `pace-zones` is on: the Pace tab is shown.
    pub pace_zones_on: bool,
    /// The pace zones, built-in first.
    pub pace_zones: Vec<PaceZoneRow>,
    /// One more zone of the user's own can be added.
    pub pace_can_add: bool,
    /// "/km" or "/mi".
    pub pace_unit: String,
    /// The threshold pace in the display unit ("4:25"); "" when none is set.
    pub threshold_pace: String,
    /// The threshold heart rate, bpm; 0 when none is set.
    pub threshold_hr: i32,
    /// Why the last typed pace was refused; "" when it was not.
    pub pace_error: String,
    /// The five heart-rate zones as the threshold heart rate suggests them; empty when there
    /// is nothing to suggest (`hr_suggestion_note` then says why, if there is a reason).
    pub hr_suggestion: Vec<HrSuggestion>,
    /// Why there is no heart-rate suggestion although a threshold heart rate is set.
    pub hr_suggestion_note: String,
    /// The platform can keep the screen on; otherwise the setting says it cannot.
    pub keep_screen_on_supported: bool,
    pub quick_speed_edit: QuickEditView,
    pub quick_incline_edit: QuickEditView,
    /// The ramp rate in the display units ("1.0 km/h/s", "0.62 mph/s").
    pub ramp_rate_text: String,
    /// Its number alone ("1.0", "0.62"), put into the stepper's field for typing.
    pub ramp_rate_number: String,
    pub ramp_room: StepRoom,
    /// The platform can speak; without it the switch shows as unavailable.
    pub voice_available: bool,
    /// Without speech: why, in plain words (what to install, or "Not available on this device
    /// yet"); empty when the platform can speak.
    pub voice_unavailable: String,
    /// The voice cue categories, in `VoiceCategory::ALL` order.
    pub voice_messages: Vec<VoiceMessage>,
    /// The "Voice" row is shown (the platform offers the voice choice).
    pub voices_shown: bool,
    /// The chosen voice, by place in `voice_options`.
    pub voice_index: i32,
    /// The voices' names, in `VoiceChoice::ALL` order.
    pub voice_options: Vec<String>,
    /// The muted word beside each name in the open list ("female", "male", ""), same order.
    pub voice_groups: Vec<String>,
    /// Every voice's name in one line, for the search of the "Voice" row.
    pub voice_names: String,
    /// One line under the choice: where the chosen voice stands ("Downloading… 42%").
    pub voice_status: String,
    /// The button beside the choice ("Download", "Cancel", "Remove"); empty: none.
    pub voice_action: String,
    /// The Test button can speak (the platform speaks).
    pub voice_test_enabled: bool,
    /// The sheet that asks before a safety cue is switched off.
    pub mute_confirm: MuteConfirm,
}

/// `MuteConfirm`: the sheet shown before a safety cue is switched off.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `MuteConfirm` in ui/types.slint")]
pub struct MuteConfirm {
    pub visible: bool,
    pub title: String,
    pub text: String,
}

/// `QuickEdit`: the quick button editor for one list. Each `can_` says whether that edit
/// would change the list (it is at a limit otherwise).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `QuickEdit` in ui/types.slint")]
pub struct QuickEditView {
    /// Place of the selected button in the list.
    pub selected: i32,
    pub can_lower: bool,
    pub can_raise: bool,
    pub can_add: bool,
    pub can_remove: bool,
    /// The list is the defaults: "Reset to defaults" would change nothing.
    pub is_default: bool,
}

/// The `SimConsole` global: the simulator panel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `SimConsole` global")]
pub struct SimConsoleView {
    /// Shown only while the simulator is the connected (or reconnecting) device.
    pub visible: bool,
    pub running: bool,
    pub speed: i32,
    pub target_speed: i32,
    pub incline: i32,
    pub safety_key_in: bool,
    pub link_dropped: bool,
    /// The simulated heart-rate sensor is the connected (or reconnecting) sensor.
    pub sensor_available: bool,
    pub sensor_contact: bool,
    pub sensor_in_range: bool,
}

/// A one-shot request to show a page. The binding sets `Nav.page` when `serial` changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NavRequest {
    /// Changes with every request; 0 = none yet.
    pub serial: u32,
    /// The page.
    pub page: Page,
}

/// `CheckStage`: where "Check my treadmill" is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckStage {
    /// The check screen is closed.
    #[default]
    Closed,
    /// Connecting the device for the read-only check.
    Connecting,
    /// Reading what the device reports.
    Reading,
    /// Listening for live data.
    Listening,
    /// The check could not run.
    Failed,
    /// The result is shown.
    Result,
    /// Connecting the device for the control test.
    TestConnecting,
    /// Asking whether the belt may move.
    TestConfirm,
    /// The control test has the belt.
    Testing,
}

/// `CheckVerdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckVerdict {
    /// Could not tell.
    #[default]
    Unknown,
    /// Works with the app: a control test passed.
    Works,
    /// The treadmill claims control; not tested.
    ShouldWork,
    /// A control test showed that part of the control works.
    WorksPartly,
    /// A control test showed that the treadmill takes no commands.
    ControlFailed,
    /// Live data only, no control.
    DataOnly,
    /// Not an FTMS treadmill.
    NotFtms,
}

/// `StepMark`: the state of one control-test step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StepMark {
    /// Not begun.
    #[default]
    Pending,
    /// In progress.
    Current,
    /// Done as asked.
    Ok,
    /// Accepted, but the belt did not get there.
    Warning,
    /// Left out, or done on the console.
    Skipped,
    /// Refused, unanswered or cut short.
    Failed,
}

/// `ConsoleAsk`: what the user has to press on the treadmill's console for the control test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConsoleAsk {
    /// Nothing.
    #[default]
    Nothing,
    /// Start: the app cannot start the belt, or control is given only while it runs.
    Start,
    /// Stop: the app cannot stop the belt.
    Stop,
}

/// `Fact`: one line of a key and its value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `Fact` in ui/types.slint")]
pub struct Fact {
    pub key: String,
    pub value: String,
}

/// `TestRow`: one step of the control test.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `TestRow` in ui/types.slint")]
pub struct TestRow {
    pub title: String,
    pub detail: String,
    pub mark: StepMark,
}

/// The `Check` global: "Check my treadmill" (feature `machine-check`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    missing_docs,
    reason = "fields mirror the `Check` global in ui/globals.slint"
)]
pub struct CheckView {
    /// The feature is on: the Devices page offers the check.
    pub enabled: bool,
    pub open: bool,
    pub stage: CheckStage,
    pub device_name: String,
    /// Index of the simulator profile in use (`fennecpace_scan::sim::Profile::ALL`).
    pub sim_profile: i32,
    /// How long the check listens, seconds.
    pub listen_s: i32,
    /// Listen progress, 0 to 1000.
    pub progress: i32,
    pub seconds_left: i32,
    /// Why the check could not run.
    pub failure: String,
    pub verdict: CheckVerdict,
    pub verdict_title: String,
    pub verdict_text: String,
    pub notes: Vec<String>,
    pub facts: Vec<Fact>,
    /// What the report file contains, in plain words.
    pub contents: String,
    pub exporting: bool,
    pub export_ok: bool,
    /// Where the report went, or why it could not be written. Empty: nothing exported yet.
    pub export_message: String,
    /// The control test is offered.
    pub can_test: bool,
    /// What the control test will do, for its confirmation.
    pub test_plan: Vec<String>,
    pub test_rows: Vec<TestRow>,
    /// How the steps went, in a few words.
    pub test_rows_note: String,
    /// The running step: its number, how many there are as things stand, its name and what it
    /// waits for.
    pub test_step: i32,
    pub test_step_count: i32,
    pub test_step_title: String,
    pub test_step_detail: String,
    /// What the test waits for on the treadmill's console.
    pub test_console: ConsoleAsk,
    pub test_message: String,
    /// Measured belt speed during the test, 0.01 km/h.
    pub test_speed: i32,
    /// Measured incline during the test, 0.1 %.
    pub test_incline: i32,
    pub test_link_lost: bool,
    pub test_stopping: bool,
    /// A control test is over; `test_rows` and `test_summary` are its record.
    pub test_done: bool,
    /// The treadmill refuses control: "Try anyway" is being asked.
    pub test_question: bool,
    /// The simulated treadmill is under test.
    pub test_simulated: bool,
    /// The simulated treadmill waits for its console: Start, or Stop, is to be pressed there.
    pub test_sim_start: bool,
    pub test_sim_stop: bool,
    pub test_summary: Vec<Fact>,
}

/// Everything the UI shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "one field per Slint global")]
pub struct View {
    pub connection: ConnectionView,
    pub run: RunView,
    pub notices: NoticesView,
    pub workouts: WorkoutsView,
    pub history: HistoryView,
    pub settings: SettingsView,
    pub sim: SimConsoleView,
    pub check: CheckView,
    pub nav: NavRequest,
    /// The window may close now. Never set while a run needs the window.
    pub quit: bool,
    pub troubleshooting: TroubleshootingView,
    pub data: DataView,
    pub transfer: TransferView,
    pub sync: SyncView,
    /// Workout files of the library (feature `workout-sharing`).
    pub share: WorkoutShareView,
    pub update: UpdateView,
    /// The display should stay on now ([`super::App::screen_on_wanted`]). Read by the
    /// platform's screen keeper, not shown.
    pub screen_on: bool,
    pub safety_notice: SafetyNoticeView,
}

/// The `SafetyNotice` global: the notice over the whole app, and its text for Settings, About.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SafetyNoticeView {
    /// Up over every page until the user agrees. Never while a run is open.
    pub shown: bool,
    /// Title of the sheet.
    pub title: String,
    /// The line under the title.
    pub lead: String,
    /// The five points, in order.
    pub points: Vec<String>,
    /// The primary button: "I understand and agree".
    pub agree: String,
    /// The second button beside agree; empty where the platform has none (Android: the
    /// system's Back and Home leave the app).
    pub quit: String,
    /// The button of the notice opened again from Settings.
    pub close: String,
}

/// Whether the session log is being written. `LogStatus` in ui/types.slint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LogStatus {
    /// Nothing is recorded.
    #[default]
    Off,
    /// Records are being written.
    Recording,
    /// The file reached its size bound; the rest of the session is not recorded.
    Full,
    /// Writing failed; nothing more is recorded this session.
    Stopped,
}

/// The `Troubleshooting` global: session log and debug export (feature `run-log`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `Troubleshooting` global")]
pub struct TroubleshootingView {
    /// The feature `run-log` ("Session log") is on.
    pub enabled: bool,
    /// Session logs are recorded (the same switch since settings version 1).
    pub recording: bool,
    /// Set by the driver from its log tap; the model leaves it `Off`.
    pub status: LogStatus,
    pub exporting: bool,
    pub export_ok: bool,
    /// Where the zip went, or why it could not be written. Empty: nothing to say.
    pub export_message: String,
}

/// The `WorkoutShare` global: workout files in the library (feature `workout-sharing`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `WorkoutShare` global")]
pub struct WorkoutShareView {
    /// The feature is on: the library offers export and import.
    pub enabled: bool,
    /// The list is a selection for "Export n".
    pub selecting: bool,
    /// Per list entry, in the order of [`WorkoutsView::workouts`]: ticked in the selection.
    pub ticked: Vec<bool>,
    /// "Export", "Export 3".
    pub export_label: String,
    pub can_export_selected: bool,
    /// A file is being written or read; `busy_text` says which.
    pub busy: bool,
    pub busy_text: String,
    /// The desktop's chooser of workout files.
    pub choose_open: bool,
    pub choose_files: Vec<ImportFileRow>,
    /// Shown instead of the list when it is empty: where the app looked.
    pub choose_empty: String,
    /// The import sheet.
    pub review_open: bool,
    /// The sheet's text: where the workouts come from and what the import does.
    pub review_text: String,
    pub rows: Vec<ShareRow>,
    /// "Import 2 workouts".
    pub confirm_text: String,
    pub can_confirm: bool,
    /// The file is a `.zwo` file: the sheet shows the Zwift pace.
    pub review_zwo: bool,
    /// The file holds recorded runs: the names of the paces to choose from, and the chosen one.
    pub route_paces: Vec<String>,
    pub route_pace: i32,
    /// The export sheet: which kind of file.
    pub format_open: bool,
    /// What is exported: a name or a number of workouts.
    pub format_title: String,
    pub format_zwo: bool,
    /// Only a `.zwo` file is asked for: no other kind to choose.
    pub format_only_zwo: bool,
    /// A `.zwo` file can hold the choice (one workout).
    pub format_can_zwo: bool,
    pub format_note: String,
    pub format_can_export: bool,
    /// The race pace of the open sheet: the place of the race in `Race::ALL`, the pace
    /// ("": not set) and the line under it.
    pub zwift_race: i32,
    pub zwift_pace: String,
    pub zwift_pace_note: String,
    pub zwift_pace_error: bool,
}

/// `ShareRow`: one workout of the file being imported.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror `ShareRow` in globals.slint")]
pub struct ShareRow {
    /// The name as typed (at first the proposal).
    pub name: String,
    /// The name in the file.
    pub original: String,
    pub ticked: bool,
    /// The file's checks passed: it can be ticked.
    pub importable: bool,
    /// Planned time, s; 0: not known (a step ends by distance or is open).
    pub duration_s: i32,
    /// Planned distance, m; 0: not known.
    pub distance_m: i32,
    /// Top speed, 0.01 km/h.
    pub peak_speed: i32,
    /// Top incline, 0.1 %.
    pub peak_incline: i32,
    /// Under the name: why it cannot be imported under this name (`name_error`), or that the
    /// name was changed because it was taken; "" for nothing.
    pub name_note: String,
    pub name_error: bool,
    /// About the workout: already there, above the limits, or why it cannot be imported.
    pub note: String,
    /// `note` says the workout cannot be imported.
    pub note_warning: bool,
}

/// The `Updates` global: Settings, "About".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateView {
    /// The running version, `v0.7.0`.
    pub version: String,
    /// The switch "Check for updates".
    pub enabled: bool,
    /// The status line; empty: nothing to say.
    pub line: String,
    /// The line under it: what stands in the way or comes next; empty: nothing.
    pub note: String,
    /// "Check now" does something.
    pub can_check: bool,
    /// "Release page" has a page to open.
    pub has_page: bool,
    /// "Update now" (or "Restart") does something now.
    pub can_update: bool,
    /// The update is in place: the button says "Restart".
    pub restart: bool,
    /// An app store updates this copy: no update controls.
    pub from_store: bool,
}

/// `YourData`: export and import of the user's data (Settings, "Your data").
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `YourData` global")]
pub struct DataView {
    /// The platform has a place to import from; without it the import is not offered.
    pub import_available: bool,
    /// Where the platform's picker takes the file from, one sentence.
    pub import_hint: String,
    /// An export or import is under way; `busy_text` says which.
    pub busy: bool,
    pub busy_text: String,
    /// The last result: what happened (`ok`) or why not; "" before any.
    pub ok: bool,
    pub message: String,
    /// A checked file waits for the user's confirmation: where it is and what it holds.
    pub confirm_open: bool,
    pub confirm_file: String,
    pub confirm_counts: String,
    /// The confirmation is of the phone transfer's codes: settings and workouts replaced,
    /// runs and saved devices untouched.
    pub confirm_partial: bool,
    /// The desktop's chooser is open: the data files found, newest first, or (none found)
    /// where the app looked.
    pub choose_open: bool,
    pub choose_files: Vec<ImportFileRow>,
    pub choose_empty: String,
}

/// Where the "Send to another device" sheet stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransferSend {
    /// Not open.
    #[default]
    Closed,
    /// What to send is chosen: everything, or workouts only (which of them).
    Choose,
    /// A code of the set is shown: `send_page` of `send_pages`.
    Codes,
    /// Too much for codes: `send_message` says so and what to do instead.
    TooMuch,
    /// No codes: `send_message` says why.
    Failed,
}

/// Where the "Receive from another device" sheet stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransferReceive {
    /// Not open.
    #[default]
    Closed,
    /// Open: the codes of the set so far, the field for a pasted link, and a line about the
    /// last link (`receive_message`, often empty).
    Open,
    /// The set is complete and being read.
    Reading,
    /// Nothing was received: `receive_message` says why.
    Failed,
}

/// The page the sheet "Sync" shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncPage {
    /// The sheet is closed.
    #[default]
    Closed,
    /// Connect the device.
    Connect,
    /// The recovery code of a new account.
    Recovery,
    /// The account and how the sync stands.
    Overview,
    /// A code that adds a device.
    AddDevice,
    /// The account's devices.
    Devices,
    /// What was deleted lately.
    Trash,
}

/// What a problem on the sheet "Sync" belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncError {
    /// There is none.
    #[default]
    None,
    /// No single field.
    General,
    /// The server's address.
    Address,
    /// The code or the invite.
    Code,
    /// The pasted link.
    Link,
    /// The account's name.
    Name,
    /// The password.
    Password,
    /// The six digits.
    Digits,
}

/// The two kinds of devices of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncGroup {
    /// The row starts no group.
    #[default]
    None,
    /// Devices with the app.
    Apps,
    /// Browsers on the server's page.
    Browsers,
}

/// A row of the sheet "Sync": a device, or something deleted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncRow {
    /// The group that starts with it.
    pub starts: SyncGroup,
    /// What it is.
    pub title: String,
    /// More about it.
    pub note: String,
}

/// `Sync`: the row in Settings and its sheet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `Sync` global")]
pub struct SyncView {
    /// The row is shown.
    pub offered: bool,
    /// Its button works: this window does the sync.
    pub can_open: bool,
    pub connected: bool,
    /// The server still knows the device.
    pub signed_in: bool,
    /// The row's note.
    pub row: String,
    /// Something needs the user (`status` says what).
    pub trouble: bool,
    pub page: SyncPage,
    /// The sheet waits for the server.
    pub busy: bool,
    /// A sync is under way.
    pub syncing: bool,
    pub account: String,
    pub server: String,
    /// How the sync stands, in a few words.
    pub headline: String,
    /// More about it.
    pub status: String,
    /// Everything here is on the server, and the other way round.
    pub in_step: bool,
    /// A raised limit can be taken: no treadmill is connected.
    pub can_answer: bool,
    /// What the sync has to know: title, text, yes, no. Empty: nothing.
    pub question: [String; 4],
    /// What the sheet asks before it goes on, likewise.
    pub confirm: [String; 4],
    pub confirm_danger: bool,
    pub error: SyncError,
    pub error_text: String,
    /// The six digits are asked for.
    pub digits_wanted: bool,
    pub scan_offered: bool,
    /// Counts the times `fill_address` and `fill_code` go into the fields.
    pub filled: i32,
    pub fill_address: String,
    pub fill_code: crate::sync::Secret,
    pub recovery: crate::sync::Secret,
    /// The code that adds a device: as a link for the QR code, to type, and its time left.
    pub code_link: crate::transfer::link::LinkText,
    pub code_text: crate::sync::Secret,
    pub code_left: String,
    /// The rows of the page are there.
    pub loaded: bool,
    pub devices: Vec<SyncRow>,
    pub gone: Vec<SyncRow>,
}

/// `PhoneTransfer`: the two sheets of the device transfer and its two Settings rows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(missing_docs, reason = "fields mirror the `PhoneTransfer` global")]
pub struct TransferView {
    /// The feature is on: the "Send to another device" row is shown.
    pub send_offered: bool,
    /// The feature is on: the "Receive from another device" row is shown.
    pub receive_offered: bool,
    /// The feature is on and the platform has a camera scanner of the app's own: "Scan
    /// codes" is offered on the receive row and in the receive sheet.
    pub scan_offered: bool,
    pub send: TransferSend,
    /// The choice: "Workouts only" (else "Everything").
    pub send_workouts_only: bool,
    /// The choice: what "Everything" carries and does on the other device.
    pub send_everything: String,
    /// The choice: the names of the saved workouts, in the library's order, and whether each
    /// is chosen.
    pub send_names: Vec<String>,
    pub send_picked: Vec<bool>,
    /// The choice: how many are chosen and how many codes that makes, or why nothing can be
    /// sent (`send_summary_warning`).
    pub send_summary: String,
    pub send_summary_warning: bool,
    /// The choice: the codes can be made ("Show codes" enabled).
    pub send_can_make: bool,
    /// The link of the code shown; prints without its data.
    pub send_link: crate::transfer::link::LinkText,
    /// Which code is shown, from 1, and how many there are.
    pub send_page: i32,
    pub send_pages: i32,
    /// One line on what the codes hold and what they do not.
    pub send_contents: String,
    /// Too much for codes, or why there are none.
    pub send_message: String,
    /// Too much for codes, and there are workouts to leave out.
    pub send_can_leave_out: bool,
    /// More than one code: the pages can turn by themselves ("Turn pages by itself" can be
    /// switched).
    pub send_can_turn: bool,
    /// The pages turn by themselves now.
    pub send_turning: bool,
    pub receive: TransferReceive,
    /// The codes of the set being collected, in order: whether each is there.
    pub receive_slots: Vec<bool>,
    pub receive_have: i32,
    pub receive_count: i32,
    /// About the last link, or why nothing was received.
    /// The title over the reason, while nothing was received.
    pub receive_title: String,
    pub receive_message: String,
}

/// A data file in the desktop's chooser.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportFileRow {
    /// File name.
    pub name: String,
    /// Date and time in local time, and size: "Wed 9 Dec 14:05 · 2.3 MB".
    pub detail: String,
}

/// Saturating conversion for the Slint `int`.
#[must_use]
pub fn int<T>(value: T) -> i32
where
    T: TryInto<i32> + Copy + PartialOrd + Default,
{
    match value.try_into() {
        Ok(v) => v,
        Err(_) if value < T::default() => i32::MIN,
        Err(_) => i32::MAX,
    }
}

/// Whole seconds of a duration as a Slint `int`, saturating.
#[must_use]
pub fn secs(duration: std::time::Duration) -> i32 {
    int(duration.as_secs())
}

/// Milliseconds of a duration as a Slint `int`, saturating.
#[must_use]
pub fn millis(duration: std::time::Duration) -> i32 {
    int(duration.as_millis())
}
