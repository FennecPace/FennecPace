//! What goes into the app model and what comes out of it, apart from the view.

use std::time::Duration;

use fennecpace_core::cues::Cue;
use fennecpace_core::session::{RunId, Sample, UnixMillis};
use fennecpace_ftms::session::{Action, Characteristic, CommandId, GattFailure};
use serde::{Deserialize, Serialize};

use fennecpace_core::workout::model::Workout;

use super::check::CheckDone;
use super::history::{RunInfo, StoredRun};
use super::saved::SavedDevice;
use super::sensor::SensorId;
use super::settings::Settings;
use super::view::{EditorField, StepEnd, StepKind, TargetMode};
use crate::run_export::RunFormat;

/// A treadmill the user can connect.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DeviceId {
    /// The in-memory simulator (feature `simulated-treadmill`).
    Simulator,
    /// A Bluetooth device, by the backend's id string.
    Ble(String),
}

impl DeviceId {
    /// The id the UI passes back in `connect(id)` and `disconnect(id)`.
    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            Self::Simulator => SIMULATOR_KEY,
            Self::Ble(id) => id,
        }
    }
}

/// UI key of the simulator entry (`disconnect("simulator")` in `devices.slint`).
pub const SIMULATOR_KEY: &str = "simulator";

/// Display units. The treadmill always gets km/h.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Units {
    /// Kilometres, km/h, min/km.
    #[default]
    Metric,
    /// Miles, mph, min/mi.
    Imperial,
}

/// The auto lap choice of the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutoLapChoice {
    /// No auto lap.
    Off,
    /// Every 1000 m.
    #[default]
    OneKm,
    /// Every 1609 m.
    OneMile,
    /// Every `auto_lap_custom_m` metres.
    Custom,
}

/// Display density outside a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Density {
    /// Compact on a wide window, touch otherwise (the UI decides).
    #[default]
    Auto,
    /// Large touch targets.
    Touch,
    /// Dense rows for mouse and keyboard.
    Compact,
}

/// Loudness of the cue sounds. Every level is audible: the mandatory cues are never silent in
/// the app (the system volume still applies).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Volume {
    /// Soft.
    Quiet,
    /// The default.
    #[default]
    Normal,
    /// Loud, for a noisy belt.
    Loud,
}

/// The on/off settings that share one callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingKey {
    /// Beep on manual and auto laps.
    LapSound,
    /// Auto lap also during workouts.
    AutoLapInWorkouts,
    /// 3-2-1 beeps before a step change that is not faster (before a faster one they always
    /// sound).
    CountdownBeeps,
    /// Master switch of the optional cue sounds.
    Sounds,
    /// Spoken cues (where the platform can speak).
    VoiceCues,
    /// Keep the screen on while a run is open.
    KeepScreenOn,
    /// Pin the app to the screen during a run.
    PinApp,
    /// List heart-rate sensors on the Devices page and reconnect the stored one.
    HeartRateSensors,
    /// Heart-rate zones; in use only while heart-rate sensors are on.
    HeartRateZones,
    /// Ramp to walking pace before stopping.
    GentleStop,
    /// Speed up before a faster workout step, so the belt is at pace when it starts.
    RampLead,
    /// Export a FIT file when a run is finished on its summary.
    ExportFitOnFinish,
    /// Export and import `.zwo` workout files.
    ZwoWorkouts,
    /// Load the map behind a route from OpenStreetMap.
    MapPictures,
}

/// Something done on the simulated treadmill's console, from the simulator panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SimOp {
    /// Press Start on the console.
    StartBelt,
    /// Press Stop on the console.
    StopBelt,
    /// Change the target speed on the console by this many 0.01 km/h.
    ChangeSpeed(i32),
    /// Change the target incline on the console by this many 0.1 %.
    ChangeIncline(i32),
    /// Pull the safety key.
    PullKey,
    /// Put the safety key back.
    InsertKey,
    /// Drop the link, and refuse new links until [`SimOp::RestoreLink`].
    DropLink,
    /// Accept links again.
    RestoreLink,
    /// The simulated heart-rate sensor finds (`true`) or loses skin contact.
    SensorContact(bool),
    /// The simulated heart-rate sensor comes back into range (`true`) or leaves it: its link
    /// drops and connects fail meanwhile.
    SensorInRange(bool),
}

/// A user intent: one per UI callback. Values are as the UI sent them; the model checks them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiIntent {
    /// Something on the sheet "Sync".
    Sync(super::sync::SyncIntent),
    /// Scan for Bluetooth treadmills.
    StartScan,
    /// Stop scanning.
    StopScan,
    /// Connect a device found by the scan or a saved one.
    Connect(String),
    /// Forget a saved device.
    ForgetDevice(String),
    /// Connect the simulator.
    ConnectSimulator,
    /// Disconnect the device with this key.
    Disconnect(String),
    /// Ask for control again.
    RequestControl,
    /// Open a free run.
    StartFreeRun,
    /// Absolute speed, 0.01 km/h.
    RequestSpeed(i32),
    /// Relative speed, 0.01 km/h, 10 per press. On a machine that counts in miles per hour a
    /// press is 0.1 mph, and so it is, as near as the machine's steps allow, if the app
    /// displays miles.
    RequestSpeedDelta(i32),
    /// Absolute incline, 0.1 %.
    RequestIncline(i32),
    /// Relative incline, 0.1 %.
    RequestInclineDelta(i32),
    /// Manual lap.
    Lap,
    /// Start the belt, from the screen that waits for it.
    StartBelt,
    /// Pause.
    Pause,
    /// Resume.
    Resume,
    /// Stop (the UI sends it after the hold).
    Stop,
    /// Skip the workout step.
    SkipStep,
    /// Extend the workout step, seconds.
    ExtendStep(i32),
    /// One more rep.
    AddRep,
    /// Today offset, s/km, absolute.
    SetTodayOffset(i32),
    /// Start-confirm sheet: go.
    ConfirmStart,
    /// Start-confirm sheet: cancel.
    CancelStart,
    /// Console override: keep the console value.
    KeepConsoleValue,
    /// Console override: back to the plan.
    BackToPlan,
    /// The incline follows the route's hills again.
    FollowHills,
    /// The map of a route.
    Map(super::map::MapIntent),
    /// Console override in a free run: OK.
    DismissConsoleOverride,
    /// Link lost: retry now.
    RetryLink,
    /// Link lost: end the run and save it.
    EndRunAndSave,
    /// Reconnect sheet: send what it lists and resume.
    SendAndResume,
    /// Reconnect sheet: send nothing.
    KeepBeltAsIs,
    /// Hide the command notice.
    DismissCommandFailure,
    /// Hide an informational toast, by id.
    DismissToast(i32),
    /// The pointer is over a toast (`true`) or left it: its timer is held meanwhile.
    HoldToast(i32, bool),
    /// Select a workout in the list.
    SelectWorkout(i32),
    /// Add a new saved workout and select it.
    NewWorkout,
    /// List the built-in templates after the saved workouts (`true`) or hide them again.
    ShowTemplates(bool),
    /// Phone editor: fold the profile chart to its header (`true`) or show it; stored.
    SetProfileCollapsed(bool),
    /// Copy the workout at this index (templates too) as a new saved workout.
    DuplicateWorkout(i32),
    /// Rename the saved workout at this index.
    RenameWorkout(i32, String),
    /// Delete the saved workout at this index (one level of undo).
    DeleteWorkout(i32),
    /// Bring back the workout deleted last.
    UndoDelete,
    /// Hide the undo notice; the delete stays.
    DismissUndo,
    /// Editor: a step at the end of the selected workout.
    AddStep,
    /// Editor: a repeat group at the end.
    AddRepeat,
    /// Editor: a step at the end of the group in this block.
    AddStepToRepeat(i32),
    /// Editor: "Repeat in repeat" on the group in this block: a repeat group goes into a new
    /// outer group, an outer group gets one more repeat group.
    AddRepeatToRepeat(i32),
    /// Editor: "Split rounds" on the group in this block: each round becomes blocks of its own.
    SplitRounds(i32),
    /// Editor: writes the incline that stands in for running outdoors into every step that has
    /// a speed.
    SuggestInclines,
    /// Editor: remove a row (a header row removes the whole group).
    RemoveRow {
        /// Block index.
        block: i32,
        /// Step inside a repeat group, -1 for a top-level step or a header.
        step: i32,
    },
    /// Editor: move a row up (`delta` < 0) or down (> 0).
    MoveRow {
        /// Block index.
        block: i32,
        /// Step inside a repeat group, -1 for a top-level row.
        step: i32,
        /// Direction.
        delta: i32,
    },
    /// Editor: the kind of a step.
    SetStepKind {
        /// Block index.
        block: i32,
        /// Step inside a repeat group, -1 for a top-level step.
        step: i32,
        /// New kind.
        kind: StepKind,
    },
    /// Editor: how a step ends.
    SetStepEnd {
        /// Block index.
        block: i32,
        /// Step inside a repeat group, -1 for a top-level step.
        step: i32,
        /// New end mode.
        end: StepEnd,
    },
    /// Editor: how a step's target is given.
    SetTargetMode {
        /// Block index.
        block: i32,
        /// Step inside a repeat group, -1 for a top-level step.
        step: i32,
        /// New mode.
        mode: TargetMode,
    },
    /// Editor: a text field was committed. The model parses it.
    SetField {
        /// Block index.
        block: i32,
        /// Step inside a repeat group, -1 for a top-level step or a header.
        step: i32,
        /// Which field.
        field: EditorField,
        /// What the user typed.
        text: String,
    },
    /// Editor: *skip last recovery* of the repeat group in this block.
    SetSkipLastRecovery(i32, bool),
    /// The paste field changed: check it.
    PasteEdited(String),
    /// Apply the pasted shorthand.
    PasteApply(String),
    /// Store the workout being edited (the editor's Save, or Save in the unsaved prompt).
    SaveWorkout,
    /// Unsaved prompt: drop the changes, then do what was asked.
    DiscardWorkout,
    /// Unsaved prompt: stay in the editor.
    KeepEditing,
    /// Phone editor: back to the list (asks first with unsaved changes).
    LeaveEditor,
    /// Navigation from the Workouts page to another page (asks first with unsaved changes).
    LeaveToPage(super::view::Page),
    /// Start the selected workout (opens the start-confirm sheet).
    StartSelected,
    /// Drop the workout that waits for a treadmill (see `Model::start_wanted`).
    CancelWantedStart,
    /// Select a run in the history.
    SelectRun(i32),
    /// Delete the run at this index in the history (one level of undo).
    DeleteRun(i32),
    /// Bring back the last deleted run.
    UndoDeleteRun,
    /// Hide the run undo notice; the delete stays.
    DismissRunUndo,
    /// Delete every run (asked for after a confirmation; no undo).
    DeleteAllRuns,
    /// Display units.
    SetUnits(Units),
    /// Auto lap.
    SetAutoLap(AutoLapChoice),
    /// The custom auto lap distance by this many metres.
    ChangeCustomLap(i32),
    /// One of the on/off settings.
    SetOption(SettingKey, bool),
    /// One voice cue category on or off, by its place in `VoiceCategory::ALL`; a place outside
    /// it is ignored.
    SetVoiceMessage(i32, bool),
    /// The sheet that asks before a safety cue is switched off: switch it off.
    ConfirmMute,
    /// The same sheet: keep the cue on.
    KeepCue,
    /// Change the speed cap by this many 0.01 km/h.
    ChangeCapSpeed(i32),
    /// Change the incline cap by this many 0.1 %.
    ChangeCapIncline(i32),
    /// The real incline of the connected treadmill at 0 %, by this much (0.1 %).
    ChangeInclineOffset(i32),
    /// Set how far one press moves the incline, by its place in `INCLINE_STEP_PRESETS`; any
    /// other index is ignored.
    SetInclineStepPreset(i32),
    /// Change how far one press moves the incline by this many 0.1 %.
    ChangeInclineStep(i32),
    /// Set the ramp rate to the preset at this place in `RampPreset::ALL` (slow, normal,
    /// fast); any other index is ignored.
    SetRampPreset(i32),
    /// Change the maximum heart rate by this many bpm.
    ChangeHrMax(i32),
    /// Move the upper boundary of heart-rate zone `number` (1 to 4) by this many bpm.
    ChangeHrZoneUpper(i32, i32),
    /// Heart-rate zones back to their defaults for the maximum.
    ResetHrZones,
    /// Something done on the Pace tab: the action, the zone's place in the list (ignored by
    /// the threshold and suggestion actions), a step count, and typed text.
    PaceZone(PaceAction, i32, i32, String),
    /// The race pace for `.zwo` files, on the Settings page.
    ZwoPace(super::workout_share::zwo::PaceEdit),
    /// A value typed into a stepper: read, put on the stepper's grid and range, and applied
    /// the way its buttons are (see `typed`). Text without a number changes nothing.
    TypeValue(super::typed::Target, String),
    /// Display density.
    SetDensity(Density),
    /// Loudness of the cue sounds.
    SetVolume(Volume),
    /// Play one cue sound at the chosen volume, to try it.
    TestSound,
    /// Pick the voice of the voice cues, by place in `VoiceChoice::ALL`.
    SetVoice(i32),
    /// The button beside the voice: download, cancel the download, or remove the voice.
    VoiceAction,
    /// Say one sentence with the voice that speaks now, to try it.
    TestVoice,
    /// Switch an experimental feature by key.
    SetFeature(String, bool),
    /// Simulator console.
    Sim(SimOp),
    /// The user asked to close the window. During a run this opens the close sheet.
    CloseRequested,
    /// The safety notice: "I understand and agree" (see `safety_notice`).
    AgreeSafetyNotice,
    /// The app is ended from outside with nobody to ask (a phone's list of recent apps): an
    /// open run is stopped as by Stop, within a bounded time, then the app may close.
    LeaveUnattended,
    /// Close sheet: end the run and quit (or, when nothing can be sent, quit all the same).
    ConfirmClose,
    /// Close sheet: back to the run.
    CancelClose,
    /// Check my treadmill: run the read-only check of the device with this key.
    CheckDevice(String),
    /// Check: give up the running check.
    CancelCheck,
    /// Check: leave the check screen.
    CloseCheck,
    /// Check: write the report file.
    ExportCheck,
    /// Check: the user wants the part that moves the belt after all, or again (connects; the
    /// confirmation follows). The first time it follows the reading by itself.
    StartControlTest,
    /// Control test, the treadmill refuses control: `true` sends one small speed change
    /// all the same.
    AnswerControlTest(bool),
    /// Allow commands to the connected treadmill although it refuses control (after a test in
    /// which it obeyed), or take that back.
    AllowDespiteRefusal(bool),
    /// Control test confirmation: yes, the belt may move.
    ConfirmControlTest,
    /// Control test confirmation: no.
    CancelControlTest,
    /// Check: the simulator profile to check and connect, by index.
    SetCheckProfile(i32),
    /// Troubleshooting: record session logs (`true`) or stop recording.
    SetRecordLogs(bool),
    /// Troubleshooting: build the debug zip and hand it to the exporter.
    ExportDebug,
    /// About: the switch "Check for updates".
    SetCheckUpdates(bool),
    /// About: "Check now".
    CheckForUpdates,
    /// About: "Update now", or "Restart" once the update is in place.
    UpdateNow,
    /// About: "Release page".
    OpenReleasePage,
    /// "Join" beside Discord, in About.
    OpenDiscord,
    /// History: export the selected run as a file of this format.
    ExportRun(RunFormat),
    /// History: the export sheet was closed; its result is let go.
    DismissRunExport,
    /// History: pick a run file and add its run to the list.
    ImportRun,
    /// History: play the selected run back on its chart, from its start.
    ReplayOpen,
    /// History: end the replay.
    ReplayClose,
    /// History: play (`true`) or pause the replay.
    ReplayPlay(bool),
    /// History: replay speed in hundredths (100: real time).
    ReplayRate(i32),
    /// History: replay speed up or down, to the next multiple of this step.
    ReplayRateStep(i32),
    /// History: jump to this second of the run.
    ReplaySeek(i32),
    /// Run summary: close it. The run was saved when the belt stopped and stays in the History.
    FinishRun,
    /// Run summary: delete the run it shows, for good, and close it.
    DiscardRun,
    /// Your data: write the data file (the user has read what it holds).
    ExportData,
    /// Your data: find the file to import and check it; the confirmation follows.
    ImportData,
    /// Your data: import the checked file.
    ConfirmImport,
    /// Your data: do not import it.
    CancelImport,
    /// Your data, the desktop's chooser: import the file at this index of the list as shown
    /// (it is read and checked; the confirmation follows).
    ChooseImport(i32),
    /// Your data, the desktop's chooser: close it without choosing.
    CancelImportChoice,
    /// Device transfer: open "Send to another device" with "Everything" chosen (the settings
    /// and all workouts), every workout ticked for "Workouts only".
    SendToPhone,
    /// Device transfer: open "Send to another device" with "Workouts only" chosen, every
    /// workout ticked (from the workout library).
    SendWorkouts,
    /// Device transfer, the choice: "Workouts only" (`true`) or "Everything".
    SendWhat(bool),
    /// Device transfer, the choice: tick or untick the saved workout at this index.
    SendPick(i32, bool),
    /// Device transfer, the choice: tick every workout (`true`) or none.
    SendPickAll(bool),
    /// Device transfer, the choice: "Show codes", make the codes of what is chosen; their
    /// pages turn by themselves.
    MakeCodes,
    /// Device transfer: too much for codes; make them of the settings alone.
    SendWithoutWorkouts,
    /// Device transfer: show the next code of the set (stops at the last) and stop the pages
    /// turning by themselves.
    NextCode,
    /// Device transfer: show the previous code of the set (stops at the first) and stop the
    /// pages turning by themselves.
    PreviousCode,
    /// Device transfer: "Turn pages by itself" switched on or off on the send sheet.
    TurnCodes(bool),
    /// Device transfer: the send sheet was closed.
    CloseSend,
    /// Device transfer: open "Receive from another device" with its field for a link.
    ReceiveData,
    /// Device transfer: a link arrived, scanned (opened in the app by the system) or pasted.
    /// It is input from anywhere: it adds one part to the codes collected, at most.
    OpenLink(crate::transfer::link::LinkText),
    /// Device transfer: the receive sheet was closed or cancelled; the codes collected go.
    CloseReceive,
    /// Device transfer: "Scan codes", open the app's own camera scanner (where the platform
    /// has one).
    ScanCodes,
    /// Device transfer: the app's scanner decoded a code with the app's link scheme. Taken as
    /// [`Self::OpenLink`] is, and answered to the scanner ([`Command::ScanAnswer`]).
    ScannedLink(crate::transfer::link::LinkText),
    /// Device transfer: what the platform reports about its scanner.
    Scanner(crate::transfer::scan::ScanEvent),
    /// Workout library: export or import workout files (feature `workout-sharing`).
    WorkoutShare(super::workout_share::ShareIntent),
    /// A quick speed button was tapped, 0.01 km/h: requested like any speed, unless the
    /// button is locked or not in the list.
    QuickSpeed(i32),
    /// A quick incline button was tapped, 0.1 %: as [`Self::QuickSpeed`].
    QuickIncline(i32),
    /// Quick button editor: select the button at this place of the list.
    QuickSelect(super::quick::QuickAxis, i32),
    /// Quick button editor: change the list (feature `quick-button-editor`).
    QuickEdit(super::quick::QuickAxis, super::quick::Edit),
    /// Custom ramp rate: change it by this many 0.01 km/h per second (the stepper sends
    /// one step, 0.1 km/h per second, either way).
    ChangeRampRate(i32),
    /// Change the speed the gentle stop slows to by this many 0.01 km/h.
    ChangeGentleStopSpeed(i32),
    /// Devices, Watch: switch "Send speed to a watch" (feature `foot-pod`).
    SwitchFootPod(bool),
    /// Devices, Watch: ask the platform's foot pod again after a refused permission or a
    /// failure.
    RetryFootPod,
}

/// The result of one GATT operation, owned so it can cross threads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GattResult {
    /// Result of `Action::Subscribe`.
    Subscribed {
        /// The characteristic.
        characteristic: Characteristic,
        /// How it went.
        result: Result<(), GattFailure>,
    },
    /// Result of `Action::Read`.
    Read {
        /// The characteristic.
        characteristic: Characteristic,
        /// The value or the failure.
        result: Result<Vec<u8>, GattFailure>,
    },
    /// Result of `Action::Write`.
    Written {
        /// The id from the action.
        id: CommandId,
        /// How it went.
        result: Result<(), GattFailure>,
    },
}

/// What a scan found a device to be, from its advertised services.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FoundKind {
    /// Advertises the Fitness Machine Service (heart rate too or not).
    #[default]
    Treadmill,
    /// Advertises the Heart Rate Service and not the Fitness Machine Service.
    HeartRateSensor,
}

/// A device found by a Bluetooth scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Backend id, passed back on connect.
    pub id: String,
    /// Treadmill or heart-rate sensor.
    pub kind: FoundKind,
    /// Advertised name, if any.
    pub name: Option<String>,
    /// Signal strength, dBm.
    pub rssi: Option<i16>,
}

/// Why a scan could not run. Shown, never fatal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanFailure {
    /// No Bluetooth adapter, or Bluetooth is off.
    NoAdapter,
    /// The platform Bluetooth service could not be used; the text says why.
    Unavailable(String),
}

/// A snapshot of the simulated treadmill for the console panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimSnapshot {
    /// Whether the belt is running (not stopped or paused).
    pub running: bool,
    /// Belt speed, 0.01 km/h.
    pub speed: u16,
    /// Target speed, 0.01 km/h.
    pub target_speed: u16,
    /// Incline, 0.1 %.
    pub incline: i16,
    /// Whether the safety key is in.
    pub safety_key_in: bool,
    /// Whether the console panel dropped the link and refuses new ones.
    pub link_blocked: bool,
}

/// One input to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// A user intent.
    Ui(UiIntent),
    /// Time passed. `now` is the wall clock, used only for dates in the history.
    Tick {
        /// Time since the previous tick.
        elapsed: Duration,
        /// Wall clock now.
        now: UnixMillis,
    },
    /// The device of the last [`Command::Connect`] is connected and its services are known.
    LinkUp,
    /// The last [`Command::Connect`] failed.
    ConnectFailed(String),
    /// The link is gone (dropped, or closed after [`Command::Disconnect`]).
    LinkDown,
    /// The result of a [`Command::Gatt`].
    Gatt(GattResult),
    /// A notification or indication.
    Notification {
        /// Full 128-bit UUID.
        characteristic: u128,
        /// Raw value.
        value: Vec<u8>,
    },
    /// The scan finished with these treadmills and heart-rate sensors.
    ScanResult(Vec<Found>),
    /// The scan could not run.
    ScanFailed(ScanFailure),
    /// A connect looked for a saved device that no scan of this session had found, and saw it.
    DeviceSeen(Found),
    /// The simulated treadmill as it is now.
    Sim(SimSnapshot),
    /// The sensor of the last [`Command::ConnectSensor`] is connected and its Heart Rate
    /// Measurement subscribed.
    SensorUp,
    /// The last [`Command::ConnectSensor`] failed.
    SensorConnectFailed(String),
    /// The sensor link is gone (dropped, or closed after [`Command::DisconnectSensor`]).
    SensorDown,
    /// A Heart Rate Measurement notification, raw.
    SensorMeasurement(Vec<u8>),
    /// The sensor's Body Sensor Location, raw.
    SensorLocation(Vec<u8>),
    /// The check of the last [`Command::StartCheck`] reached this stage.
    CheckStage(fennecpace_scan::inspect::Stage),
    /// The check of the last [`Command::StartCheck`] is over.
    CheckDone(Box<CheckDone>),
    /// The check of the last [`Command::StartCheck`] could not run: no connection.
    CheckFailed(String),
    /// The result of the last [`Command::ExportReport`]: where the report went in plain words,
    /// or why it could not be written.
    Exported(Result<String, String>),
    /// The store could not save, delete or restore a run: what did not happen, and why.
    RunStoreFailed {
        /// The toast's title, such as "Run not saved".
        title: &'static str,
        /// The system's reason.
        why: String,
    },
    /// This many runs cut off in an earlier session were found at the start and are stored.
    RunsRecovered(usize),
    /// This many runs that could not be saved at their end are stored now.
    HeldRunsSaved(usize),
    /// The settings or the saved devices could not be stored: what did not happen, and why.
    NotStored {
        /// The toast's title.
        title: &'static str,
        /// The system's reason.
        why: String,
    },
    /// The stored runs, read at start: totals and laps, without their series.
    RunsLoaded(Vec<RunInfo>),
    /// The offset of local time from UTC now, as the platform tells it; `None`: it cannot.
    /// Sent at start and whenever it changes (a time zone or daylight saving change). Only
    /// for what the user reads: a new run keeps the offset of its start (see
    /// [`local_time`](super::local_time)).
    UtcOffset(Option<super::local_time::UtcOffset>),
    /// The answer to [`Command::LoadRunSeries`]: the run's samples, or `None` if its file
    /// could not be read.
    RunSeries(RunId, Option<Vec<Sample>>),
    /// The result of the last [`Command::ExportDebug`]: where the zip went in plain words, or
    /// why it could not be written. Never mixed with [`Input::Exported`], the check's.
    DebugExported(Result<String, String>),
    /// The result of the last [`Command::ExportRun`]: where the file went in plain words, or
    /// why there is none.
    RunExported(Result<String, String>),
    /// A picked run file was read: its run, or why there is none, in plain words.
    RunFile(Result<Box<crate::model::history::StoredRun>, String>),
    /// The result of [`Command::ExportData`].
    DataExported(Result<String, String>),
    /// The user closed the "Save as" dialog of an export of this kind without choosing:
    /// nothing was written, nothing is shown.
    ExportCancelled(crate::export::FileKind),
    /// The store's answer to each [`Command::SaveWorkouts`], in order: done, or why not.
    WorkoutsSaved(Result<(), String>),
    /// The store's answer to [`Command::SaveAgreement`]: written, or why not.
    AgreementSaved(Result<(), String>),
    /// The answer to [`Command::FindImport`]: what the checked file holds, or why there is
    /// nothing to import.
    ImportReady(Result<super::data::Preview, String>),
    /// The answer to [`Command::FindImport`] when the user closed the picker without choosing
    /// a file: nothing happens.
    ImportCancelled,
    /// The answer to [`Command::FindImport`] on a platform where the user chooses in the app
    /// (the desktop): the data files found, for the chooser.
    ImportChoices(super::found_files::FileChoices),
    /// The driver's answer to [`Command::ExportWorkouts`], [`Command::FindWorkoutFile`] or
    /// [`Command::OpenWorkoutFile`].
    WorkoutFile(super::workout_share::FileAnswer),
    /// The answer to [`Command::ApplyImport`]: the runs are stored; the rest is for the model.
    Imported(Result<Box<crate::backup::Imported>, String>),
    /// The answer to [`Command::ReadCodes`]: what the unpacked and checked set holds (a data
    /// set of everything the driver keeps, as after [`Command::FindImport`]; or workouts
    /// alone, for the import sheet of workout files), or why it is no data set.
    CodesRead(Result<super::transfer::Received, String>),
    /// The platform's foot pod reached this state (after [`Command::FootPodStart`]).
    FootPod(super::foot_pod::PodState),
    /// A diagnostics note of the platform's foot pod: for the session log only, rate-limited;
    /// changes no state.
    FootPodNote(String),
    /// A hint of the platform's foot pod for the user (`None`: cleared); changes no state and
    /// nothing that is sent.
    FootPodHint(Option<super::foot_pod::PodHint>),
    /// A report of the updater thread (after [`Command::Update`] or
    /// [`Command::OpenReleasePage`]).
    Update(crate::update::Report),
    /// A report of a voice download or removal.
    Voice(super::voices::VoiceReport),
    /// A picture of the map, or why there is none (after [`Command::LoadTiles`]).
    Tile(super::map::TileReport),
    /// An answer of the sync server, or runs of it that were written.
    Sync(crate::sync::Report),
}

/// One thing for the driver to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Do this effect of the update checker off the driver loop (a request, a download, the
    /// install, a restart) and report [`Input::Update`]. Never touches a treadmill.
    Update(fennecpace_update::Effect),
    /// Open this release page in the system's browser.
    OpenReleasePage(String),
    /// Open the invitation to the project's Discord server in the system's browser.
    OpenDiscord,
    /// Get these pictures of the map, from this device or OpenStreetMap, and report
    /// [`Input::Tile`] for each.
    LoadTiles(Vec<super::map::TileId>),
    /// Perform this GATT operation on the current link and report [`Input::Gatt`]. Comes only
    /// from the belt controller.
    Gatt(Action),
    /// Connect this device and report [`Input::LinkUp`] or [`Input::ConnectFailed`]. A
    /// Bluetooth device no scan of this session found is looked for first (reported with
    /// [`Input::DeviceSeen`]); if it is not seen the connect fails with
    /// [`super::saved::NOT_FOUND`].
    Connect(DeviceId),
    /// Connect this heart-rate sensor next to the treadmill and report [`Input::SensorUp`] or
    /// [`Input::SensorConnectFailed`]; then its measurements, until [`Input::SensorDown`].
    /// Independent of the treadmill link. A sensor no scan found is looked for first, as for
    /// [`Command::Connect`].
    ConnectSensor(SensorId),
    /// Close the sensor link; report [`Input::SensorDown`] when it is closed.
    DisconnectSensor,
    /// Close the current link; report [`Input::LinkDown`] when it is closed.
    Disconnect,
    /// Scan for Bluetooth treadmills and heart-rate sensors.
    StartScan,
    /// Stop a running scan.
    StopScan,
    /// Do this on the simulator's console.
    Sim(SimOp),
    /// Store these settings.
    SaveSettings(Settings),
    /// Store these settings, which hold the user's agreement to the safety notice; the store
    /// answers with [`Input::AgreementSaved`].
    SaveAgreement(Settings),
    /// Store the user's saved workouts (not the built-in templates), in list order.
    SaveWorkouts(Vec<Workout>),
    /// Store the saved devices, in list order. Never the simulated ones.
    SaveDevices(Vec<SavedDevice>),
    /// Sound this cue at this volume. Fire and forget: the player never blocks and never fails
    /// the run.
    PlayCue(Cue, Volume),
    /// Say this sentence at this cue volume, cutting off whatever is still being said. Fire and
    /// forget like [`Command::PlayCue`]: nothing comes back, and a speech engine that fails or
    /// is missing changes nothing else.
    Speak(String, Volume),
    /// The voice cues are said by this voice from now on.
    UseVoice(super::voices::VoiceChoice),
    /// Download this voice (on a thread of its own) and report with [`Input::Voice`].
    DownloadVoice(super::voices::VoiceChoice),
    /// Stop the download of this voice; it reports [`super::voices::VoiceFailure::Cancelled`].
    CancelVoiceDownload(super::voices::VoiceChoice),
    /// Remove this downloaded voice and report with [`Input::Voice`].
    RemoveVoice(super::voices::VoiceChoice),
    /// Voice cues were switched on: get the speech engine ready (the built-in voice loads its
    /// model in the background), so the first sentence of a run is not late.
    PrepareSpeech,
    /// Stop speaking at once (the run was stopped, voice cues were switched off).
    StopSpeech,
    /// Check this device on a link of its own, read-only, and report [`Input::CheckStage`]s,
    /// then [`Input::CheckDone`] or [`Input::CheckFailed`].
    StartCheck(DeviceId),
    /// Give up the running check and close its link. Nothing is reported for it any more.
    CancelCheck,
    /// The simulator stands for a machine of this profile from now on (its next connect and
    /// its next check).
    SimProfile(fennecpace_scan::sim::Profile),
    /// Write this report where the user finds it and report [`Input::Exported`].
    ExportReport {
        /// File name without directory.
        file_name: String,
        /// The file's text.
        contents: String,
    },
    /// Store this finished run (a file of its own) and keep at most
    /// [`super::history::MAX_RUNS`] runs, dropping the oldest.
    SaveRun(Box<StoredRun>),
    /// Keep this copy of the open run, in place of the one before, until the run is saved or
    /// forgotten: the next start finds it if this session is cut off.
    KeepRun(Box<StoredRun>),
    /// The open run ended and is not to be saved: drop its copy.
    ForgetKeptRun(RunId),
    /// Read the sample series of this stored run and report [`Input::RunSeries`].
    LoadRunSeries(RunId),
    /// Delete this stored run, keeping it for one [`Command::RestoreRun`]; a run kept from
    /// an earlier delete is gone for good.
    DeleteRun(RunId),
    /// Ask the sync server; the answer has the same number.
    Sync(u64, crate::sync::ServerRequest),
    /// Write these runs of the sync server to files; the answer has the same number.
    StoreSyncedRuns(u64, Vec<crate::sync::FetchedRun>),
    /// These runs are in these files now: they belong to the stored runs.
    AdoptRuns(Vec<(RunInfo, std::path::PathBuf)>),
    /// Delete a run for good: it was deleted on another device.
    RemoveRun(RunId),
    /// Store what the sync remembers; `None`: remove it.
    SaveSync(Option<Box<crate::persist::sync::SyncFile>>),
    /// Keep every run, or only the newest ones.
    KeepAllRuns(bool),
    /// Read the list of runs again. It reads every file: only while no treadmill is connected.
    ReloadRuns,
    /// Open the web page of the user's sync server in the browser.
    OpenServerPage(String),
    /// Bring back the run of the last [`Command::DeleteRun`].
    RestoreRun(RunId),
    /// The run of the last [`Command::DeleteRun`] will not be restored: remove it for good.
    ForgetDeletedRun,
    /// Delete every stored run, for good.
    DeleteAllRuns,
    /// Build the debug zip (the session logs on disk, `info`, the check report) off the
    /// driver loop, hand it to the exporter and report [`Input::DebugExported`].
    ExportDebug {
        /// File name of the zip, without directory.
        file_name: String,
        /// Text of `info.json`: app, platform, flags and settings, without device ids.
        info: String,
        /// The last check report of this session, already redacted.
        check_report: Option<String>,
    },
    /// Write this run as a file of `format` where the user finds it and report
    /// [`Input::RunExported`]. `samples`: the series if it is in memory; `None`: read it from
    /// the store first.
    ExportRun {
        /// Totals, laps and pauses.
        info: Box<RunInfo>,
        /// The series, if the model has it.
        samples: Option<Vec<Sample>>,
        /// FIT or TCX.
        format: RunFormat,
        /// The user asked for this file, so he is asked where to save it where the platform
        /// can ask. `false`: the export at the end of a run, which goes to the usual folder
        /// without a question.
        ask: bool,
    },
    /// Write the user's data file (these and every stored run) where the user finds it and
    /// report [`Input::DataExported`].
    ExportData {
        /// The settings in force.
        settings: Box<Settings>,
        /// The saved workouts.
        workouts: Vec<Workout>,
        /// The saved devices.
        devices: Vec<SavedDevice>,
    },
    /// Have the platform pick the data file to import (Android: the system's picker), check
    /// all of it, keep it, and report [`Input::ImportReady`], or [`Input::ImportCancelled`] if
    /// none was chosen; or (the desktop) list the data files found for the app's own chooser
    /// with [`Input::ImportChoices`]. Nothing is written.
    FindImport,
    /// Read and check the data file the user chose in the app's chooser, keep it, and report
    /// [`Input::ImportReady`]: the same check as a picked file. Nothing is written.
    OpenImport {
        /// Where it is.
        path: std::path::PathBuf,
        /// How it is shown.
        name: String,
    },
    /// Apply the kept file: back up the settings file, add its runs, report [`Input::Imported`]
    /// and then the new run list ([`Input::RunsLoaded`]).
    ApplyImport,
    /// Let the kept file go.
    ForgetImport,
    /// Device transfer: unpack and check the bytes of a complete set of codes (its checksum
    /// held), keep the data set, and report [`Input::CodesRead`]. Nothing is written.
    ReadCodes(crate::transfer::Packed),
    /// Device transfer: open the platform's camera scanner (its permission question first).
    /// What follows comes back as [`UiIntent::Scanner`] and [`UiIntent::ScannedLink`].
    OpenScanner,
    /// Device transfer: show this in the open scanner, closing it on `finish`.
    ScanAnswer(crate::transfer::scan::ScanAnswer),
    /// Device transfer: ask the platform's scanner again whether it has a camera (the receive
    /// sheet opened); the answer comes back as [`crate::transfer::scan::ScanEvent::Available`].
    RecheckScanner,
    /// Write these workouts into one workout file ([`crate::workout_file`]) where the user
    /// finds it and report [`Input::WorkoutFile`] with the result.
    ExportWorkouts(Vec<Workout>),
    /// Write this workout into a `.zwo` file ([`crate::zwo`]) for a runner with this race
    /// pace, as [`Command::ExportWorkouts`].
    ExportZwo(Workout, crate::zwo::RacePace),
    /// Have the platform pick a run file, read and check it and report [`Input::RunFile`].
    /// Nothing is written.
    FindRunFile,
    /// Read and check this run file, handed to the app from outside, and report
    /// [`Input::RunFile`]; a `copy` made for the app is removed.
    OpenRunFile {
        /// Where it is.
        path: std::path::PathBuf,
        /// How it is shown to the user.
        name: String,
        /// It is a copy made for the app.
        copy: bool,
    },
    /// Have the platform pick a workout file (Android: the system's picker), read and check it
    /// and report [`Input::WorkoutFile`]; or (the desktop) list the workout files found for
    /// the app's own chooser. Nothing is written.
    FindWorkoutFile,
    /// Read and check the workout file the user chose in the app's chooser, or one handed to
    /// the app from outside, and report [`Input::WorkoutFile`]. Nothing is written; a copy is
    /// removed once read.
    OpenWorkoutFile {
        /// Where it is.
        path: std::path::PathBuf,
        /// How it is shown.
        name: String,
        /// It is a copy the platform made for the app: removed once read.
        copy: bool,
    },
    /// Remove this copy of a file handed to the app from outside that is not read (the import
    /// was refused). Only ever a copy the platform made in the app's own storage.
    DiscardWorkoutFile(std::path::PathBuf),
    /// Start the platform's foot pod (or start it over) and report its states with
    /// [`Input::FootPod`]. Data out only: nothing a watch writes comes back.
    FootPodStart,
    /// Stop the platform's foot pod: no advertising, no watch connected.
    FootPodStop,
    /// Notify this RSC Measurement to the subscribed watches. Fire and forget.
    FootPodSend(Vec<u8>),
}

/// What [`UiIntent::PaceZone`] does. The zone is the one at the intent's index; steps are in
/// presses of a stepper button (positive = the plus button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaceAction {
    /// Name the zone with the text.
    Rename,
    /// Move the zone's slow end by this many steps (plus = slower).
    SlowStep,
    /// Move the zone's fast end by this many steps (plus = slower).
    FastStep,
    /// The slow end as typed, a pace in the display unit.
    SlowTyped,
    /// The fast end as typed.
    FastTyped,
    /// A built-in zone back to the default table.
    Reset,
    /// A new zone of the user's own at the end of the list.
    Add,
    /// Delete a zone of the user's own.
    Delete,
    /// Move the threshold pace by this many steps (plus = slower).
    ThresholdPaceStep,
    /// The threshold pace as typed; empty text clears it.
    ThresholdPaceTyped,
    /// No threshold pace.
    ThresholdPaceClear,
    /// Move the threshold heart rate by this many bpm.
    ThresholdHrStep,
    /// The threshold heart rate as typed; empty text clears it.
    ThresholdHrTyped,
    /// No threshold heart rate.
    ThresholdHrClear,
    /// Take the ranges the threshold pace suggests for the built-in zones.
    ApplySuggestion,
    /// Take the heart-rate zones the threshold heart rate suggests.
    ApplyHrSuggestion,
}
