//! The driver: runs the [`App`] model on a background thread.
//!
//! One thread with a single-threaded tokio runtime owns the model. Its loop waits for the next
//! of: a user intent from the UI thread, an event from a link, scan or connect task, or the
//! 100 ms tick. Each becomes one [`Input`]; the [`Command`]s that come back are performed
//! (GATT operations are handed to the link task, connects and scans are spawned), and the new
//! view is pushed to the UI.
//!
//! The simulator's clock is moved by the same tick, in real time, so a simulated belt
//! accelerates and reports Treadmill Data at 1 Hz as a real one would.
//!
//! "Check my treadmill" is a third link with its own task ([`check`]): read-only, on its own
//! generation, ended by its own abort signal.
//!
//! Nothing here builds a GATT operation: [`Command::Gatt`] carries the belt controller's.
//!
//! A Bluetooth device that no scan of this session found (a saved one) is looked for first
//! ([`ble::find`]); what that finds is kept as if a scan had found it, then the connect (or the
//! check) goes on as usual.
//!
//! A heart-rate sensor is a second link with its own task ([`sensor`]), its own generation and
//! its own close signal. It never shares a task, a queue or a lock with the treadmill link, so
//! sensor I/O cannot delay a treadmill operation.

mod ble;
pub(crate) mod check;
mod link;
mod sensor;
pub(crate) mod share;
#[cfg(test)]
mod sync_tests;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use fennecpace_ble::{Adapter, Advertisement, BleTransport};
use fennecpace_core::session::UnixMillis;
use fennecpace_ftms::session::{Action, GattFailure};
use fennecpace_scan::abort::{Abort, AbortHandle};
use fennecpace_scan::sim::Profile;
use fennecpace_sim::{Effort, SimConfig, SimulatedHeartRateSensor};
use tokio::sync::mpsc::error::SendError;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::backup::Found;
use crate::backup::pick::{self, ImportPicker, Picked};
use crate::export::{Contents, FileKind, ReportExporter, SaveDone};
use crate::ext::SystemTimeExt as _;
use crate::local_time::Zone;
use crate::model::found_files::{FileChoices, FoundFile};
use crate::model::history::StoredRun;
use crate::model::local_time::UtcOffset;
use crate::model::sensor::SensorId;
use crate::model::view::View;
use crate::model::workout_share::FileAnswer;
use crate::model::{
    App, CloseOutcome, Command, DeviceId, FoundKind, GattResult, Input, SimOp, UiIntent,
};
use crate::persist::Store;
use crate::runlog::{self, Tap};
use crate::simulator::{SimDevice, apply_sensor, reaching};
use crate::sound::CuePlayer;

/// How often time moves for the model and the simulator.
pub const TICK: Duration = Duration::from_millis(100);

/// A message from the UI thread.
#[derive(Debug)]
pub enum Message {
    /// A user intent.
    Ui(UiIntent),
    /// Stop the belt if a run is open ([`UiIntent::LeaveUnattended`]), then close down.
    Leave,
    /// Close down.
    Quit,
}

/// Something from a task, tagged with the link generation it belongs to.
enum Event {
    /// An input for the model. Link inputs of an older generation are dropped.
    Input(u64, Input),
    /// A Bluetooth connect of this generation succeeded.
    BleConnected(u64, BleTransport),
    /// A scan finished.
    ScanDone(ble::ScanDone),
    /// An input from the heart-rate sensor link of this sensor generation.
    Sensor(u64, Input),
    /// An input from the check of this check generation.
    Check(u64, Input),
    /// A connect or check looked for a device and saw it. Kept whatever the generation: it is
    /// a fact about the device, not about a link.
    Located(Box<ble::Located>),
    /// An export of this kind was saved (where it went), failed (why), or was cancelled
    /// (`None`).
    Saved(FileKind, Option<Result<String, String>>),
    /// The import picker answered; the file is read with at most this many bytes.
    ImportPicked(Picked, u64),
    /// The picker answered a pick of a workout file.
    WorkoutFilePicked(Picked),
    /// The picked run file was read (what it holds, or why not).
    RunFileRead(Result<Box<StoredRun>, String>),
    /// The platform's foot pod reached this state.
    FootPod(crate::foot_pod::PodState),
    /// A diagnostics note of the platform's foot pod, for the session log.
    FootPodNote(String),
    /// A hint of the platform's foot pod for the user, or `None`: cleared.
    FootPodHint(Option<crate::foot_pod::PodHint>),
    /// A report of an updater thread.
    Update(crate::update::Report),
    /// A voice download or removal reported.
    Voice(crate::model::voices::VoiceReport),
    /// A picture of the map was loaded, or not.
    Tile(crate::model::map::TileReport),
    /// A report of the sync's threads.
    Sync(crate::sync::Report),
}

struct LinkHandle {
    operations: UnboundedSender<Action>,
}

/// The driver loop's state.
struct Driver<P> {
    app: App,
    store: Store,
    push: P,
    events: UnboundedSender<Event>,
    link: Option<LinkHandle>,
    generation: u64,
    /// Raising it abandons the treadmill connect under way (search and connect).
    connect_abort: Option<AbortHandle>,
    sim: Option<SimDevice>,
    /// The simulated heart-rate sensor; it follows the simulated belt.
    sim_sensor: SimulatedHeartRateSensor,
    /// Dropping it closes the current sensor link.
    sensor_close: Option<oneshot::Sender<()>>,
    /// Raising it abandons the sensor connect under way (search and connect).
    sensor_abort: Option<AbortHandle>,
    sensor_generation: u64,
    adapters: Vec<Adapter>,
    /// The advertisement of each device the last scan found, by id.
    seen: HashMap<String, Advertisement>,
    /// The machine the simulator stands for.
    sim_profile: Profile,
    /// Raising it ends the running check.
    check_abort: Option<AbortHandle>,
    check_generation: u64,
    /// Where exported reports go.
    exporter: std::sync::Arc<dyn ReportExporter>,
    /// How a data file to import is picked; `None`: no import.
    import: Option<std::sync::Arc<dyn ImportPicker>>,
    /// The checked data file waiting for the user's confirmation.
    pending_import: Option<Box<crate::backup::DataFile>>,
    /// The scan under way and what stops it.
    scan: Option<(AbortHandle, JoinHandle<()>)>,
    /// A stopped scan, until the adapter has ended it: the next one waits for that.
    ending_scan: Option<JoinHandle<()>>,
    queue: VecDeque<Input>,
    /// Cue sounds; never blocks.
    player: Box<dyn CuePlayer>,
    /// Voice cues; output only, never fails the caller.
    voice: crate::speech::Voice,
    /// The session log's tap. It only observes: see [`runlog`].
    tap: Tap,
    /// Where the session logs are, for the debug export.
    logs: Option<std::path::PathBuf>,
    /// The monotonic clock the session log's timestamps come from.
    clock: Instant,
    /// The platform's foot pod ("Send speed to a watch"); output only, never fails the caller.
    pod: crate::foot_pod::Pod,
    /// The update checker's I/O.
    updates: Option<crate::update::Updates>,
    /// The voices downloaded on demand.
    voices: Option<crate::voices::Voices>,
    /// The pictures of the map.
    tiles: Option<crate::map_tiles::MapTiles>,
    /// The threads of the sync.
    sync: crate::sync::worker::Worker,
    /// The settings of the last save, if it failed.
    settings_unsaved: Option<crate::model::settings::Settings>,
    /// Where the offset of local time comes from.
    zone: std::sync::Arc<dyn Zone>,
    /// The offset last handed to the model.
    utc_offset: Option<UtcOffset>,
    /// The wall-clock second the offset was last asked for; asked once a second at most.
    offset_checked_s: Option<u64>,
    /// The platform's camera scanner ("Scan codes"), if it has one.
    scanner: Option<std::sync::Arc<dyn crate::transfer::scan::CodeScanner>>,
    /// A copy is with every task that holds a Bluetooth link, until the link is closed.
    open_links: mpsc::Sender<()>,
    /// When the runs that could not be saved are tried again.
    save_again_at: Instant,
}

/// Said where the platform has no picker.
const NO_PICKER: &str = "This device has no place to import from.";

/// How long the end of the driver waits for the adapter to stop scanning.
const SCAN_END_WAIT: Duration = Duration::from_millis(500);

/// How long the end of the driver waits for the state of the sync to be written.
const SYNC_END_WAIT: Duration = Duration::from_secs(2);

/// How long the driver waits before it tries again to save a run.
const SAVE_AGAIN: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(30)
};

/// How long the end of the program waits for its Bluetooth links to close. A link left open
/// keeps the treadmill from being found again.
const CLOSE_LINKS: Duration = Duration::from_secs(2);

/// Wall clock in ms since the Unix epoch; 0 if the clock is before it.
fn wall_clock() -> UnixMillis {
    SystemTime::now().unix_millis().unwrap_or(UnixMillis(0))
}

/// Records on stderr how a close during a run ended, so that it is on file after the window
/// is gone.
fn report_close(outcome: CloseOutcome) {
    let what = match outcome {
        CloseOutcome::NoRun => return,
        CloseOutcome::BeltStopped => "the run was ended and the belt stopped",
        CloseOutcome::SlowedOnly => {
            "the run was ended; the app cannot stop this treadmill, the belt was slowed to its \
             lowest speed and has to be stopped on the console"
        }
        CloseOutcome::TimedOut => {
            "the run was ended but the stop did not finish in time; the belt may still be moving"
        }
        CloseOutcome::NothingSent => {
            "the run was ended without a link to the treadmill; nothing was sent and the belt \
             keeps its speed"
        }
    };
    eprintln!("fennecpace: closed during a run: {what}");
}

/// Folders the driver reads from or writes to besides the store.
#[derive(Debug, Clone, Default)]
pub struct Folders {
    /// Where session logs go; `None`: none are written.
    pub logs: Option<std::path::PathBuf>,
    /// How a data file to import is picked; `None`: no import (the model does not offer it
    /// either).
    pub import: Option<std::sync::Arc<dyn ImportPicker>>,
    /// The update checker's I/O; `None`: nothing is asked (the model has no checker either).
    pub updates: Option<crate::update::Updates>,
    /// The voices downloaded on demand; `None`: none (the model does not offer them either).
    pub voices: Option<crate::voices::Voices>,
    /// The pictures of the map; `None`: none (the model does not ask for them either).
    pub tiles: Option<crate::map_tiles::MapTiles>,
    /// Where the offset of local time comes from; `None`: nowhere (every offset unknown).
    pub zone: Option<std::sync::Arc<dyn Zone>>,
    /// The platform's camera scanner; `None`: none (the model does not offer it either).
    pub scanner: Option<std::sync::Arc<dyn crate::transfer::scan::CodeScanner>>,
}

/// What the driver plays, says and sends out: the outputs that nothing comes back from into
/// a run.
pub struct Audio {
    /// Cue sounds.
    pub player: Box<dyn CuePlayer>,
    /// Voice cues.
    pub voice: crate::speech::Voice,
    /// The foot pod's measurements to a watch.
    pub pod: crate::foot_pod::Pod,
}

impl std::fmt::Debug for Audio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Audio")
            .field("voice", &self.voice)
            .field("pod", &self.pod)
            .finish_non_exhaustive()
    }
}

/// Runs the model until [`Message::Quit`] or until the sender is dropped. Calls `push` with
/// every new view and hands cue sounds, voice cues and the foot pod's measurements to `audio`.
/// Blocks the calling thread; start it on a thread of its own.
///
/// # Errors
///
/// The tokio runtime could not be built.
pub fn run<P: FnMut(View)>(
    app: App,
    store: Store,
    messages: UnboundedReceiver<Message>,
    push: P,
    audio: Audio,
    exporter: std::sync::Arc<dyn ReportExporter>,
    folders: Folders,
) -> std::io::Result<()> {
    let Folders {
        logs,
        import,
        updates,
        voices,
        tiles,
        zone,
        scanner,
    } = folders;
    if let Some(dir) = &logs {
        // Old session logs go at every start, whether this one records or not.
        runlog::writer::purge_at_start(dir.clone());
    }
    let Audio { player, voice, pod } = audio;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let (events, event_rx) = mpsc::unbounded_channel();
    let (open_links, links_closed) = mpsc::channel(1);
    let sync = {
        let events = events.clone();
        let dir = store
            .sync_path()
            .and_then(|path| path.parent().map(std::path::Path::to_path_buf));
        crate::sync::worker::Worker::new(dir, move |report| {
            // As elsewhere: only a driver that is shutting down stops listening.
            let _ = events.send(Event::Sync(report));
        })
    };
    let driver = Driver {
        app,
        store,
        push,
        events,
        link: None,
        generation: 0,
        connect_abort: None,
        sim: None,
        sim_sensor: SimulatedHeartRateSensor::new(),
        sensor_close: None,
        sensor_abort: None,
        sensor_generation: 0,
        adapters: Vec::new(),
        seen: HashMap::new(),
        sim_profile: Profile::FullControl,
        check_abort: None,
        check_generation: 0,
        exporter,
        import,
        pending_import: None,
        scan: None,
        ending_scan: None,
        queue: VecDeque::new(),
        player,
        voice,
        tap: Tap::in_dir(logs.clone()),
        logs,
        clock: Instant::now(),
        pod,
        updates,
        voices,
        tiles,
        sync,
        settings_unsaved: None,
        zone: zone.unwrap_or_else(|| std::sync::Arc::new(crate::local_time::NoZone)),
        utc_offset: None,
        offset_checked_s: None,
        scanner,
        open_links,
        save_again_at: Instant::now(),
    };
    let mut store = runtime.block_on(async {
        let store = driver.main(messages, event_rx).await;
        // The driver is gone, and its senders with it: the link tasks close their links now.
        wait_for_links(links_closed).await;
        store
    });
    // The last try, once the treadmill is let go. What fails here has its copy for the next
    // start (`persist::runs`).
    if store.runs().holds_unsaved() {
        store.runs().save_held();
        if store.runs().holds_unsaved() {
            eprintln!("fennecpace: closed with a run that could not be saved");
        }
    }
    Ok(())
}

/// Waits until every task that holds a link has ended, [`CLOSE_LINKS`] at most.
async fn wait_for_links(mut closed: mpsc::Receiver<()>) {
    // Nothing is ever sent: the channel ends with the last sender.
    if tokio::time::timeout(CLOSE_LINKS, closed.recv())
        .await
        .is_err()
    {
        eprintln!("fennecpace: a Bluetooth link did not close in time");
    }
}

impl<P: FnMut(View)> Driver<P> {
    /// The stored runs' list, with the offset of local time at each start.
    fn load_runs(&mut self) -> Vec<crate::model::history::RunInfo> {
        let (mut runs, report) = self.store.runs().load_index();
        report_runs(&report);
        fill_offsets(&mut runs, self.zone.as_ref());
        runs
    }

    /// Asks the platform for the offset of local time at `now`, once a wall-clock second at
    /// most, and tells the model when it changed (a time zone or daylight saving change) or
    /// when `always`.
    fn check_offset(&mut self, now: UnixMillis, always: bool) {
        let second = now.0 / 1000;
        if !always && self.offset_checked_s == Some(second) {
            return;
        }
        self.offset_checked_s = Some(second);
        let offset = self.zone.offset_at(now);
        if always || offset != self.utc_offset {
            self.utc_offset = offset;
            self.queue.push_back(Input::UtcOffset(offset));
        }
    }

    async fn main(
        mut self,
        mut messages: UnboundedReceiver<Message>,
        mut events: UnboundedReceiver<Event>,
    ) -> Store {
        let mut ticker = tokio::time::interval(TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last = Instant::now();
        let mut close_reported = false;
        let mut leaving = false;
        let view = self.view();
        (self.push)(view);
        // The offset of local time first: the dates of the list below and of a new run use it.
        self.check_offset(wall_clock(), true);
        // The window is up; the run list is read here, on this thread, and shows when it is
        // read (see `persist::runs`).
        let recovered = self.store.runs().recover();
        let runs = self.load_runs();
        self.queue.push_back(Input::RunsLoaded(runs));
        if recovered > 0 {
            self.queue.push_back(Input::RunsRecovered(recovered));
        }
        loop {
            tokio::select! {
                message = messages.recv() => match message {
                    Some(Message::Ui(intent)) => self.queue.push_back(Input::Ui(intent)),
                    Some(Message::Leave) => {
                        leaving = true;
                        self.queue.push_back(Input::Ui(UiIntent::LeaveUnattended));
                    }
                    Some(Message::Quit) | None => break,
                },
                Some(event) = events.recv() => self.event(event),
                _ = ticker.tick() => {
                    let now = Instant::now();
                    let elapsed = now.saturating_duration_since(last);
                    last = now;
                    let mut effort = Effort::default();
                    if let Some(sim) = &self.sim {
                        sim.sim.advance(elapsed);
                        let state = sim.sim.state();
                        effort = Effort { speed: state.speed, incline: state.incline };
                        self.queue.push_back(Input::Sim(sim.snapshot()));
                    }
                    self.sim_sensor.advance(elapsed, effort);
                    let wall = wall_clock();
                    self.check_offset(wall, false);
                    self.save_again(now);
                    self.queue.push_back(Input::Tick { elapsed, now: wall });
                }
            }
            while let Some(input) = self.queue.pop_front() {
                let log_ms = self.log_ms();
                self.tap.input(log_ms, &input);
                let commands = self.app.handle(input);
                let recording = self.app.recording();
                // The Bluetooth trace follows the same switch as the session log.
                fennecpace_ble::trace::set_enabled(recording);
                self.tap.notes(log_ms, recording, self.app.take_notes());
                for command in commands {
                    self.perform(command);
                }
            }
            if !close_reported && let Some(outcome) = self.app.close_outcome() {
                close_reported = true;
                report_close(outcome);
            }
            if leaving && close_reported {
                break;
            }
            let view = self.view();
            (self.push)(view);
        }
        // Dropping the links' senders makes their tasks disconnect. The foot pod stops
        // advertising and lets its watches go.
        self.pod.stop();
        self.end_link();
        self.end_sensor_link();
        if let Some(check) = self.check_abort.take() {
            check.abort();
        }
        self.stop_scan();
        if let Some(scan) = self.ending_scan.take() {
            // Bounded: an adapter that does not answer must not hold the window open.
            let _ = tokio::time::timeout(SCAN_END_WAIT, scan).await;
        }
        // A connect that ended just before the end: its link is still in the queue.
        events.close();
        while let Ok(event) = events.try_recv() {
            if let Event::BleConnected(_, transport) = event {
                close_unwanted(transport, self.open_links.clone());
            }
        }
        // What the sync remembers is written on a thread of its own: its last write ends first.
        self.sync.flush(SYNC_END_WAIT);
        // Last of all: the log file is finished, with a bounded wait for its writer.
        self.tap.close(self.log_ms());
        self.store
    }

    /// Tries again to save the runs that could not be saved, every [`SAVE_AGAIN`]. Not while a
    /// run is open: a failing disk can take its time, and a Stop goes through this thread.
    fn save_again(&mut self, now: Instant) {
        if now < self.save_again_at || !self.store.runs().holds_unsaved() || self.app.run_is_open()
        {
            return;
        }
        self.save_again_at = now + SAVE_AGAIN;
        let saved = self.store.runs().save_held();
        if saved > 0 {
            self.queue.push_back(Input::HeldRunsSaved(saved));
        }
    }

    /// Milliseconds on the session log's clock.
    fn log_ms(&self) -> i64 {
        i64::try_from(self.clock.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    /// The model's view, with what only the driver knows: whether the session log is being
    /// written. Nothing of the log goes back into the model.
    fn view(&self) -> View {
        let mut view = self.app.view();
        view.troubleshooting.status = self.tap.status();
        view
    }

    /// The adapter that saw this device in the last scan, and what the device advertised.
    fn known(&self, id: &str) -> Option<(Adapter, Advertisement)> {
        let advertisement = self.seen.get(id)?;
        let adapter = self
            .adapters
            .iter()
            .find(|a| a.index() == advertisement.adapter_index)?;
        Some((adapter.clone(), advertisement.clone()))
    }

    /// Ends the running check, if any: its link closes and what it still reports is outdated.
    /// Stops the scan under way, if there is one. Its task ends by itself, once the adapter has
    /// stopped scanning: aborting the task would leave a phone scanning.
    fn stop_scan(&mut self) {
        if let Some((stop, task)) = self.scan.take() {
            stop.abort();
            self.ending_scan = Some(task);
        }
    }

    fn cancel_check(&mut self) {
        self.check_generation = self.check_generation.wrapping_add(1);
        if let Some(check) = self.check_abort.take() {
            check.abort();
        }
    }

    /// Starts a check on a link of its own. Never touches the treadmill link.
    fn start_check(&mut self, device: DeviceId) {
        self.cancel_check();
        let generation = self.check_generation;
        let (handle, abort) = Abort::new();
        let events = self.events.clone();
        match device {
            DeviceId::Simulator => {
                tokio::spawn(check::run_simulated(
                    self.sim_profile,
                    self.sim_config(),
                    generation,
                    abort,
                    events,
                ));
            }
            DeviceId::Ble(id) => {
                let known = self.known(&id);
                let open = self.open_links.clone();
                tokio::spawn(async move {
                    let _open = open;
                    // A saved treadmill no scan found is looked for first.
                    match locate(known, &id, FoundKind::Treadmill, &events, &abort).await {
                        Ok((adapter, advertisement)) => {
                            check::run_bluetooth(adapter, advertisement, generation, abort, events)
                                .await;
                        }
                        Err(reason) => {
                            // Only a driver that is shutting down stops listening.
                            let _ =
                                events.send(Event::Check(generation, Input::CheckFailed(reason)));
                        }
                    }
                });
            }
        }
        self.check_abort = Some(handle);
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Input(generation, input) => {
                if generation == self.generation {
                    self.queue.push_back(input);
                }
            }
            Event::BleConnected(generation, transport) => {
                if generation == self.generation {
                    self.connect_abort = None;
                    self.start_link(transport);
                    self.queue.push_back(Input::LinkUp);
                } else {
                    // Cancelled or replaced while it was being made: nobody wants it. Dropping
                    // a Bluetooth link does not close it on every platform, so it is closed.
                    close_unwanted(transport, self.open_links.clone());
                }
            }
            Event::Sensor(generation, input) => {
                if generation == self.sensor_generation {
                    self.queue.push_back(input);
                }
            }
            Event::Check(generation, input) => {
                if generation == self.check_generation {
                    if matches!(input, Input::CheckDone(_) | Input::CheckFailed(_)) {
                        self.check_abort = None;
                    }
                    self.queue.push_back(input);
                }
            }
            Event::Located(located) => {
                let ble::Located {
                    adapters,
                    found,
                    advertisement,
                    ..
                } = *located;
                for adapter in adapters {
                    if !self.adapters.iter().any(|a| a.index() == adapter.index()) {
                        self.adapters.push(adapter);
                    }
                }
                self.seen.insert(found.id.clone(), advertisement);
                self.queue.push_back(Input::DeviceSeen(found));
            }
            Event::ScanDone(result) => {
                self.scan = None;
                match result {
                    Ok((adapters, found)) => {
                        self.adapters = adapters;
                        let (found, seen): (Vec<_>, Vec<_>) = found.into_iter().unzip();
                        self.seen = seen
                            .into_iter()
                            .map(|ad: Advertisement| (ad.id.clone(), ad))
                            .collect();
                        self.queue.push_back(Input::ScanResult(found));
                    }
                    Err(failure) => self.queue.push_back(Input::ScanFailed(failure)),
                }
            }
            Event::Saved(kind, saved) => self.queue.push_back(saved_input(kind, saved)),
            Event::ImportPicked(picked, max_bytes) => self.import_picked(picked, max_bytes),
            Event::RunFileRead(read) => self.queue.push_back(Input::RunFile(read)),
            Event::WorkoutFilePicked(picked) => {
                // Where the platform's picker could not be opened, the app's own chooser.
                let answer = match &picked {
                    Picked::Unavailable(why) => share::fallback_choices(
                        self.import.as_ref(),
                        self.zone.as_ref(),
                    )
                    .map(|choices| {
                        eprintln!("fennecpace: no file dialog ({why}); the app's own list instead");
                        FileAnswer::Choices(choices)
                    }),
                    _ => None,
                };
                self.queue.push_back(Input::WorkoutFile(
                    answer.unwrap_or_else(|| share::open(picked)),
                ));
            }
            Event::FootPod(state) => self.queue.push_back(Input::FootPod(state)),
            Event::FootPodNote(text) => self.queue.push_back(Input::FootPodNote(text)),
            Event::FootPodHint(hint) => self.queue.push_back(Input::FootPodHint(hint)),
            Event::Update(report) => self.queue.push_back(Input::Update(report)),
            Event::Voice(report) => self.queue.push_back(Input::Voice(report)),
            Event::Tile(report) => self.queue.push_back(Input::Tile(report)),
            Event::Sync(mut report) => {
                if let crate::sync::Report::Stored(_, Ok(runs)) = &mut report {
                    for (info, _) in runs {
                        fill_offsets(std::slice::from_mut(info), self.zone.as_ref());
                    }
                }
                self.queue.push_back(Input::Sync(report));
            }
        }
    }

    fn start_link<T>(&mut self, transport: T)
    where
        T: fennecpace_ftms::transport::Transport + Send + 'static,
    {
        let (operations, rx) = mpsc::unbounded_channel();
        let open = self.open_links.clone();
        let link = link::run(transport, self.generation, rx, self.events.clone());
        tokio::spawn(async move {
            link.await;
            drop(open);
        });
        self.link = Some(LinkHandle { operations });
    }

    /// Ends the treadmill link and the connect under way, if any: what they still report is
    /// outdated, the link task disconnects when its sender is dropped, a connect in progress
    /// is abandoned.
    fn end_link(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.link = None;
        if let Some(connect) = self.connect_abort.take() {
            connect.abort();
        }
    }

    /// As [`Self::end_link`], for the heart-rate sensor.
    fn end_sensor_link(&mut self) {
        self.sensor_generation = self.sensor_generation.wrapping_add(1);
        self.sensor_close = None;
        if let Some(connect) = self.sensor_abort.take() {
            connect.abort();
        }
    }

    /// The simulated treadmill the next connect or check gets: the chosen profile, able to
    /// reach the user's limits.
    fn sim_config(&self) -> SimConfig {
        let settings = self.app.settings();
        reaching(
            self.sim_profile.config(),
            (settings.cap_speed, settings.cap_incline),
        )
    }

    fn perform(&mut self, command: Command) {
        match command {
            Command::Gatt(action) => self.gatt(action),
            Command::PlayCue(cue, volume) => self.player.play(cue, volume),
            Command::Speak(text, volume) => self.voice.speak(&text, volume),
            Command::PrepareSpeech => self.voice.prepare(),
            Command::UseVoice(voice) => self.voice.use_voice(voice),
            Command::StopSpeech => self.voice.stop(),
            Command::Connect(DeviceId::Simulator) => {
                self.end_link();
                let config = self.sim_config();
                // Built again for changed limits, unless its belt runs or its link is held down.
                if self.sim.as_ref().is_some_and(|device| {
                    device.config != config && !device.link_blocked && device.at_rest()
                }) {
                    self.sim = None;
                }
                let device = self.sim.get_or_insert_with(|| SimDevice::new(config));
                if device.link_blocked {
                    self.queue.push_back(Input::ConnectFailed(
                        "the simulator's link is dropped (restore it on the panel)".to_owned(),
                    ));
                } else {
                    let link = device.sim.connect();
                    self.start_link(link);
                    self.queue.push_back(Input::LinkUp);
                }
            }
            Command::Connect(DeviceId::Ble(id)) => {
                self.end_link();
                let (handle, abort) = Abort::new();
                self.connect_abort = Some(handle);
                let known = self.known(&id);
                let events = self.events.clone();
                let generation = self.generation;
                let open = self.open_links.clone();
                tokio::spawn(async move {
                    let located = locate(known, &id, FoundKind::Treadmill, &events, &abort).await;
                    let event = match located {
                        Ok((adapter, _)) => ble::connect(adapter, id, &abort).await,
                        Err(reason) => Err(reason),
                    };
                    let event = match event {
                        Ok(transport) => Event::BleConnected(generation, transport),
                        Err(reason) => Event::Input(generation, Input::ConnectFailed(reason)),
                    };
                    // A closed receiver means the driver is shutting down: nobody is left to
                    // take the link, so it is closed here.
                    if let Err(SendError(Event::BleConnected(_, transport))) = events.send(event) {
                        close_unwanted(transport, open);
                    }
                });
            }
            Command::Disconnect => {
                // The model already knows; later events of this link are outdated. A connect
                // in progress is abandoned (the user's Cancel).
                self.end_link();
            }
            Command::StartScan => {
                if self.scan.is_none() {
                    let events = self.events.clone();
                    let before = self.ending_scan.take();
                    let (stop, abort) = Abort::new();
                    let task = tokio::spawn(async move {
                        if let Some(before) = before {
                            let _ = before.await;
                        }
                        if let Some(done) = ble::scan(&abort).await {
                            // As above: only a driver that is shutting down stops listening.
                            let _ = events.send(Event::ScanDone(done));
                        }
                    });
                    self.scan = Some((stop, task));
                }
            }
            Command::StopScan => self.stop_scan(),
            Command::ConnectSensor(id) => self.connect_sensor(id),
            Command::DisconnectSensor => {
                // The task disconnects when its close sender is dropped (also a link that is
                // made after this); later events of this link are outdated; a connect in
                // progress is abandoned.
                self.end_sensor_link();
            }
            Command::Sim(op @ (SimOp::SensorContact(_) | SimOp::SensorInRange(_))) => {
                apply_sensor(&self.sim_sensor, op);
            }
            Command::Sim(op) => {
                if let Some(sim) = &mut self.sim {
                    sim.apply(op);
                    self.queue.push_back(Input::Sim(sim.snapshot()));
                }
            }
            Command::SaveSettings(settings) => {
                let result = self.store.save(&settings);
                if let Err(error) = &result {
                    self.not_stored("Settings not saved", error);
                }
                self.settings_unsaved = result.err().map(|_| settings);
            }
            Command::SaveAgreement(settings) => {
                let result = self.store.save(&settings);
                if let Err(error) = &result {
                    eprintln!("fennecpace: the safety notice's agreement not saved: {error}");
                }
                self.queue
                    .push_back(Input::AgreementSaved(result.map_err(|e| e.to_string())));
            }
            Command::SaveWorkouts(list) => {
                let result = self.store.save_workouts(&list);
                if let Err(error) = &result {
                    eprintln!("fennecpace: workouts not saved: {error}");
                }
                self.queue
                    .push_back(Input::WorkoutsSaved(result.map_err(|e| e.to_string())));
            }
            Command::SaveDevices(list) => {
                if let Err(error) = self.store.save_devices(&list) {
                    self.not_stored("Devices not saved", &error);
                }
            }
            Command::SaveRun(run) => {
                if let Err(error) = self.store.runs().save_or_hold(&run) {
                    self.save_again_at = Instant::now() + SAVE_AGAIN;
                    self.run_store_failed(
                        "Run not saved yet",
                        &format!("{error}. Keep the app open: it tries again every half minute."),
                    );
                }
            }
            // The run itself goes on: at its end the save says it if the disk is still full.
            Command::KeepRun(run) => {
                if let Err(error) = self.store.runs().keep(&run) {
                    eprintln!("fennecpace: no copy of the open run: {error}");
                }
            }
            Command::ForgetKeptRun(id) => self.store.runs().forget_kept(id),
            Command::LoadRunSeries(id) => {
                let samples = self.store.runs().load_series(id);
                self.queue.push_back(Input::RunSeries(id, samples));
            }
            Command::DeleteRun(id) => {
                if let Err(error) = self.store.runs().delete(id) {
                    self.run_store_failed("Run not deleted", &error);
                }
            }
            Command::RestoreRun(id) => {
                if let Err(error) = self.store.runs().restore(id) {
                    self.run_store_failed("Run not restored", &error);
                }
            }
            Command::ForgetDeletedRun => self.store.runs().forget_deleted(),
            Command::Sync(number, mut request) => {
                if let crate::sync::ServerRequest::Write(_, _, items) = &mut request {
                    for item in items {
                        if let crate::sync::Content::Run(id) = item.content
                            && let Some(path) = self.store.runs().path_of(id)
                        {
                            item.content = crate::sync::Content::File(path.to_owned());
                        }
                    }
                }
                self.sync.ask(number, request);
            }
            Command::StoreSyncedRuns(number, runs) => match self.store.runs().dir() {
                Some(dir) => self.sync.store(number, dir.to_owned(), runs),
                None => self
                    .queue
                    .push_back(Input::Sync(crate::sync::Report::Stored(
                        number,
                        Err("there is no folder for them".to_owned()),
                    ))),
            },
            Command::AdoptRuns(runs) => {
                for (info, path) in runs {
                    self.store.runs().adopt(&info, path);
                }
            }
            Command::RemoveRun(id) => {
                if let Err(error) = self.store.runs().remove(id) {
                    self.run_store_failed("Run not deleted", &error);
                }
            }
            Command::SaveSync(file) => {
                // Never ahead of the settings: at the next start the old ones would look like a
                // new change made here, and go to every device.
                if let Some(settings) = self.settings_unsaved.take()
                    && self.store.save(&settings).is_err()
                {
                    self.settings_unsaved = Some(settings);
                    return;
                }
                if let Some(path) = self.store.sync_path() {
                    self.sync.save(path, file);
                }
            }
            Command::KeepAllRuns(on) => {
                self.store.runs().keep_all(on);
            }
            Command::ReloadRuns => {
                let runs = self.load_runs();
                self.queue.push_back(Input::RunsLoaded(runs));
            }
            Command::OpenServerPage(url) => {
                if let Some(updates) = &self.updates {
                    updates.open_server(url, update_report(&self.events));
                }
            }
            Command::DeleteAllRuns => {
                if let Err(error) = self.store.runs().delete_all() {
                    self.run_store_failed("Not every run was deleted", &error);
                }
            }
            Command::StartCheck(device) => self.start_check(device),
            Command::CancelCheck => self.cancel_check(),
            Command::SimProfile(profile) => {
                // The model sends this only while nothing is connected to the simulator: the
                // next connect builds the new machine.
                self.sim_profile = profile;
                self.sim = None;
            }
            // Requests, downloads and installs run on threads of their own: a slow network
            // never holds this loop.
            Command::Update(effect) => {
                if let Some(updates) = &self.updates {
                    updates.spawn(effect, update_report(&self.events));
                }
            }
            Command::LoadTiles(ids) => {
                if let Some(tiles) = &self.tiles {
                    let events = self.events.clone();
                    tiles.load(ids, move |report| {
                        // As elsewhere: only a driver that is shutting down stops listening.
                        let _ = events.send(Event::Tile(report));
                    });
                }
            }
            Command::DownloadVoice(voice) => {
                if let Some(voices) = &self.voices {
                    voices.download(voice, voice_report(&self.events));
                }
            }
            Command::CancelVoiceDownload(voice) => {
                if let Some(voices) = &self.voices {
                    voices.cancel(voice);
                }
            }
            Command::RemoveVoice(voice) => {
                if let Some(voices) = &self.voices {
                    voices.remove(voice, voice_report(&self.events));
                }
            }
            Command::OpenReleasePage(url) => {
                if let Some(updates) = &self.updates {
                    updates.open_page(url, update_report(&self.events));
                }
            }
            Command::OpenDiscord => {
                if let Some(updates) = &self.updates {
                    updates.open_discord(update_report(&self.events));
                }
            }
            Command::ExportReport {
                file_name,
                contents,
            } => {
                self.save(
                    FileKind::CheckReport,
                    &file_name,
                    Contents::Text(contents),
                    String::new(),
                );
            }
            Command::ExportDebug {
                file_name,
                info,
                check_report,
            } => {
                // Reading the logs and compressing them takes time: on a thread of its own.
                let job = runlog::bundle::Job {
                    logs: self.logs.clone(),
                    file_name,
                    info,
                    check_report,
                    flushed: self.tap.flush(),
                };
                let exporter = std::sync::Arc::clone(&self.exporter);
                let events = self.events.clone();
                let name = job.file_name.clone();
                crate::background::on_own_thread(
                    "fennecpace-debug-export",
                    move || runlog::bundle::zip(job),
                    move |zip| {
                        let done = saved_as(events, FileKind::DebugInfo, String::new());
                        match zip {
                            Ok(bytes) => exporter.save(
                                FileKind::DebugInfo,
                                &name,
                                Contents::Bytes {
                                    bytes,
                                    mime: runlog::bundle::MIME.to_owned(),
                                },
                                done,
                            ),
                            Err(why) => done(Some(Err(why))),
                        }
                    },
                    Err,
                );
            }
            Command::ExportRun {
                info,
                samples,
                format,
                ask,
            } => {
                let samples = samples.or_else(|| self.store.runs().load_series(info.id));
                match crate::run_export::prepare(&info, samples.as_deref(), format) {
                    // The export at the end of a run: no question, the usual folder.
                    Ok((file_name, bytes)) if !ask => {
                        let result = self.exporter.export_bytes(
                            FileKind::Run,
                            &file_name,
                            &bytes,
                            format.mime(),
                        );
                        self.queue.push_back(Input::RunExported(result));
                    }
                    Ok((file_name, bytes)) => self.save(
                        FileKind::Run,
                        &file_name,
                        Contents::Bytes {
                            bytes,
                            mime: format.mime().to_owned(),
                        },
                        String::new(),
                    ),
                    Err(why) => self.queue.push_back(Input::RunExported(Err(why))),
                }
            }
            Command::ExportData {
                settings,
                workouts,
                devices,
            } => {
                match data_file(
                    &settings,
                    &workouts,
                    &devices,
                    &mut self.store,
                    self.zone.as_ref(),
                ) {
                    Ok((file_name, bytes, note)) => self.save(
                        FileKind::Data,
                        &file_name,
                        Contents::Bytes {
                            bytes,
                            mime: crate::backup::MIME.to_owned(),
                        },
                        note,
                    ),
                    Err(why) => self.queue.push_back(Input::DataExported(Err(why))),
                }
            }
            Command::FindImport => {
                self.pending_import = None;
                match &self.import {
                    // The desktop: the files for the app's own chooser.
                    Some(picker) if let Some(listing) = picker.list() => {
                        let choices =
                            file_choices(listing.files, &listing.folders, self.zone.as_ref());
                        self.queue.push_back(Input::ImportChoices(choices));
                    }
                    Some(picker) => {
                        // Answered later from another thread (Android); the answer comes back
                        // as an event.
                        let events = self.events.clone();
                        let max_bytes = picker.max_bytes();
                        picker.pick(Box::new(move |picked| {
                            let _ = events.send(Event::ImportPicked(picked, max_bytes));
                        }));
                    }
                    None => self
                        .queue
                        .push_back(Input::ImportReady(Err(NO_PICKER.to_owned()))),
                }
            }
            Command::OpenImport { path, name } => {
                // The file chosen in the app's chooser: the same check as a picked file. A
                // file gone or unreadable since the list fails it with its reason.
                let max_bytes = self
                    .import
                    .as_ref()
                    .map_or(crate::backup::MAX_IMPORT_BYTES, |p| p.max_bytes());
                let picked = Picked::File(pick::PickedFile {
                    path,
                    name,
                    copy: false,
                });
                self.import_picked(picked, max_bytes);
            }
            Command::ApplyImport => {
                let result = match self.pending_import.take() {
                    Some(data) => crate::backup::apply(&mut self.store, *data).map(Box::new),
                    None => Err("the file is no longer there; import it again".to_owned()),
                };
                // Codes bring no runs: the list stays, and with it the undo of a deleted run.
                let applied = result
                    .as_ref()
                    .is_ok_and(|done| done.scope == crate::backup::Scope::Everything);
                self.queue.push_back(Input::Imported(result));
                if applied {
                    let runs = self.load_runs();
                    self.queue.push_back(Input::RunsLoaded(runs));
                }
            }
            Command::ForgetImport => self.pending_import = None,
            Command::ReadCodes(packed) => self.read_codes(&packed.0),
            Command::OpenScanner => {
                let opened = self.scanner.as_ref().map_or_else(
                    || Err("this device has no scanner".to_owned()),
                    |s| s.open(),
                );
                if let Err(why) = opened {
                    self.queue.push_back(Input::Ui(UiIntent::Scanner(
                        crate::transfer::scan::ScanEvent::Failed(why),
                    )));
                }
            }
            Command::ScanAnswer(answer) => {
                if let Some(scanner) = &self.scanner {
                    scanner.answer(&answer);
                }
            }
            Command::RecheckScanner => {
                if let Some(scanner) = &self.scanner {
                    scanner.recheck();
                }
            }
            Command::ExportWorkouts(workouts) => {
                match share::file(&workouts, self.zone.as_ref(), wall_clock()) {
                    Ok((file_name, bytes)) => self.save(
                        FileKind::Workouts,
                        &file_name,
                        Contents::Bytes {
                            bytes,
                            mime: crate::workout_file::MIME.to_owned(),
                        },
                        String::new(),
                    ),
                    Err(why) => self
                        .queue
                        .push_back(Input::WorkoutFile(FileAnswer::Exported(Err(why)))),
                }
            }
            Command::ExportZwo(workout, own) => match crate::zwo::export(&workout, own) {
                Ok(bytes) => self.save(
                    FileKind::Workouts,
                    &crate::zwo::file_name(&workout.name),
                    Contents::Bytes {
                        bytes,
                        mime: crate::zwo::MIME.to_owned(),
                    },
                    String::new(),
                ),
                Err(why) => self
                    .queue
                    .push_back(Input::WorkoutFile(FileAnswer::Exported(Err(why)))),
            },
            Command::FindRunFile => match &self.import {
                Some(picker) => {
                    let events = self.events.clone();
                    picker.pick_runs(Box::new(move |picked| {
                        // Read here, on the picker's thread: a big file never holds this loop.
                        if let Some(read) = crate::run_file::read(picked) {
                            // As elsewhere: only a driver that is shutting down stops listening.
                            let _ = events.send(Event::RunFileRead(read.map(Box::new)));
                        }
                    }));
                }
                None => self
                    .queue
                    .push_back(Input::RunFile(Err(NO_PICKER.to_owned()))),
            },
            Command::OpenRunFile { path, name, copy } => {
                let picked = Picked::File(pick::PickedFile { path, name, copy });
                if let Some(read) = crate::run_file::read(picked) {
                    self.queue.push_back(Input::RunFile(read.map(Box::new)));
                }
            }
            Command::FindWorkoutFile => {
                let events = self.events.clone();
                let done = Box::new(move |picked| {
                    // As elsewhere: only a driver that is shutting down stops listening.
                    let _ = events.send(Event::WorkoutFilePicked(picked));
                });
                match share::pick_user_file(self.import.as_ref(), self.zone.as_ref(), done) {
                    share::UserPick::Choices(choices) => self
                        .queue
                        .push_back(Input::WorkoutFile(FileAnswer::Choices(choices))),
                    share::UserPick::Later => {}
                    share::UserPick::Nothing => {
                        self.queue
                            .push_back(Input::WorkoutFile(FileAnswer::Read(Err(
                                NO_PICKER.to_owned()
                            ))));
                    }
                }
            }
            Command::OpenWorkoutFile { path, name, copy } => {
                let picked = Picked::File(pick::PickedFile { path, name, copy });
                self.queue
                    .push_back(Input::WorkoutFile(share::open(picked)));
            }
            Command::DiscardWorkoutFile(path) => {
                crate::open_with::discard(Picked::File(pick::PickedFile {
                    path,
                    name: String::new(),
                    copy: true,
                }));
            }
            Command::FootPodStart => {
                // States, notes and hints come from the platform's threads; they reach the model as
                // events.
                let events = self.events.clone();
                self.pod.start(std::sync::Arc::new(move |signal| {
                    let event = match signal {
                        crate::foot_pod::PodSignal::State(state) => Event::FootPod(state),
                        crate::foot_pod::PodSignal::Note(text) => Event::FootPodNote(text),
                        crate::foot_pod::PodSignal::Hint(hint) => Event::FootPodHint(hint),
                    };
                    // As elsewhere: only a driver that is shutting down stops listening.
                    let _ = events.send(event);
                }));
            }
            Command::FootPodStop => self.pod.stop(),
            Command::FootPodSend(measurement) => self.pod.send(&measurement),
        }
    }

    /// The run store could not do what was asked: said to the user, who sees the list as if
    /// it had.
    fn run_store_failed(&mut self, title: &'static str, error: &dyn std::fmt::Display) {
        eprintln!("fennecpace: {title}: {error}");
        self.queue.push_back(Input::RunStoreFailed {
            title,
            why: error.to_string(),
        });
    }

    /// Tells the user that something was not written.
    fn not_stored(&mut self, title: &'static str, error: &dyn std::fmt::Display) {
        eprintln!("fennecpace: {title}: {error}");
        self.queue.push_back(Input::NotStored {
            title,
            why: error.to_string(),
        });
    }

    /// Hands a file to the exporter, which may ask the user where first (the desktop's "Save
    /// as" dialog, off this thread); the answer comes back as an event.
    fn save(&self, kind: FileKind, file_name: &str, contents: Contents, note: String) {
        self.exporter.save(
            kind,
            file_name,
            contents,
            saved_as(self.events.clone(), kind, note),
        );
    }

    /// Reads and checks what the import picker gave (the same [`pick::open`] for every
    /// platform) and tells the model: what it holds, why not, or that nothing was picked.
    /// Where the platform's picker could not be opened, its fallback chooser lists the files.
    fn import_picked(&mut self, picked: Picked, max_bytes: u64) {
        self.pending_import = None;
        if let Picked::Unavailable(why) = &picked
            && let Some(listing) = self.import.as_ref().and_then(|p| p.fallback())
        {
            eprintln!("fennecpace: no file dialog ({why}); the app's own list instead");
            let choices = file_choices(listing.files, &listing.folders, self.zone.as_ref());
            self.queue.push_back(Input::ImportChoices(choices));
            return;
        }
        let Some(result) = pick::open(picked, max_bytes) else {
            self.queue.push_back(Input::ImportCancelled);
            return;
        };
        let result = result.map(|(file, data)| {
            let preview = crate::model::data::Preview {
                file,
                workouts: data.workouts.len(),
                devices: data.devices.list().len(),
                runs: data.runs.len(),
                scope: data.scope,
            };
            self.pending_import = Some(Box::new(data));
            preview
        });
        self.queue.push_back(Input::ImportReady(result));
    }

    /// The bytes of a complete set of codes (device transfer): unpacked and checked. A data
    /// set of everything is kept for the confirmation like a picked file; workouts alone go
    /// to the model for the import sheet of workout files. Small and bounded
    /// ([`crate::transfer::payload::MAX_INFLATED`]), so read at once.
    fn read_codes(&mut self, bytes: &[u8]) {
        use crate::model::transfer::Received;
        use crate::transfer::payload::Unpacked;
        self.pending_import = None;
        let result = crate::transfer::payload::unpack(bytes)
            .map(|unpacked| match unpacked {
                Unpacked::Everything(data) => {
                    let preview = crate::model::data::Preview {
                        file: "the codes you scanned".to_owned(),
                        workouts: data.workouts.len(),
                        devices: 0,
                        runs: 0,
                        scope: data.scope,
                    };
                    self.pending_import = Some(data);
                    Received::Everything(preview)
                }
                Unpacked::Workouts(file) => Received::Workouts(file),
            })
            .map_err(|why| format!("The data cannot be imported: {why}."));
        self.queue.push_back(Input::CodesRead(result));
    }

    /// Starts a sensor link next to the treadmill's. Never touches the treadmill link.
    fn connect_sensor(&mut self, id: SensorId) {
        self.end_sensor_link();
        let generation = self.sensor_generation;
        let (close, close_rx) = oneshot::channel();
        self.sensor_close = Some(close);
        let events = self.events.clone();
        match id {
            SensorId::Simulator => match self.sim_sensor.connect() {
                Some(link) => {
                    tokio::spawn(sensor::run(link, generation, close_rx, events));
                }
                None => self.queue.push_back(Input::SensorConnectFailed(
                    "the simulated sensor is out of range".to_owned(),
                )),
            },
            SensorId::Ble(id) => {
                let known = self.known(&id);
                let (handle, abort) = Abort::new();
                self.sensor_abort = Some(handle);
                let open = self.open_links.clone();
                tokio::spawn(async move {
                    let _open = open;
                    let located =
                        locate(known, &id, FoundKind::HeartRateSensor, &events, &abort).await;
                    let connected = match located {
                        Ok((adapter, _)) => ble::connect(adapter, id, &abort).await,
                        Err(reason) => Err(reason),
                    };
                    match connected {
                        Ok(transport) => sensor::run(transport, generation, close_rx, events).await,
                        Err(reason) => {
                            // As above: only a driver that is shutting down stops listening.
                            let _ = events.send(Event::Sensor(
                                generation,
                                Input::SensorConnectFailed(reason),
                            ));
                        }
                    }
                });
            }
        }
    }

    fn gatt(&mut self, action: Action) {
        self.tap
            .op(self.log_ms(), &log_op(&action), self.link.is_some());
        if let Some(link) = &self.link
            && link.operations.send(action.clone()).is_ok()
        {
            return;
        }
        // No link: answer at once, as the transport would.
        let failed = Err(GattFailure::Disconnected);
        self.queue.push_back(Input::Gatt(match action {
            Action::Subscribe(characteristic) => GattResult::Subscribed {
                characteristic,
                result: failed,
            },
            Action::Read(characteristic) => GattResult::Read {
                characteristic,
                result: Err(GattFailure::Disconnected),
            },
            Action::Write { id, .. } => GattResult::Written { id, result: failed },
        }));
    }
}

/// A GATT action as the session log's tap takes it: borrowed, to be copied into a record.
pub(crate) fn log_op(action: &Action) -> runlog::Op<'_> {
    match action {
        Action::Subscribe(characteristic) => runlog::Op::Subscribe(*characteristic),
        Action::Read(characteristic) => runlog::Op::Read(*characteristic),
        Action::Write { id, value } => runlog::Op::Write { key: *id, value },
    }
}

/// The adapter to connect `id` with, and what `id` advertises: `known` (a scan of this session
/// saw it), or else the one that sees it when looked for; that is reported to the driver as [`Event::Located`]. Fails
/// with the plain reason (`NOT_FOUND` when it was not seen).
async fn locate(
    known: Option<(Adapter, Advertisement)>,
    id: &str,
    kind: FoundKind,
    events: &UnboundedSender<Event>,
    cancel: &Abort,
) -> Result<(Adapter, Advertisement), String> {
    if let Some(known) = known {
        return Ok(known);
    }
    let located = ble::find(id, kind, cancel).await?;
    let known = (located.adapter.clone(), located.advertisement.clone());
    // A closed receiver means the driver is shutting down; nothing is left to tell.
    let _ = events.send(Event::Located(Box::new(located)));
    Ok(known)
}

/// Closes a link that was made after the model stopped wanting it (cancelled or replaced while
/// connecting), on a task of its own so the driver loop never waits for it. `open` counts it
/// for [`wait_for_links`] until then.
fn close_unwanted<T>(mut transport: T, open: mpsc::Sender<()>)
where
    T: fennecpace_ftms::transport::Transport + Send + 'static,
{
    tokio::spawn(async move {
        // Best effort: a link that is already gone changes nothing.
        let _ = transport.disconnect().await;
        drop(open);
    });
}

/// The user's data file: its name, its bytes, and what to add to where it went (stored runs
/// that could not be read and are not in it).
fn data_file(
    settings: &crate::model::settings::Settings,
    workouts: &[fennecpace_core::workout::model::Workout],
    devices: &[crate::model::saved::SavedDevice],
    store: &mut Store,
    zone: &dyn Zone,
) -> Result<(String, Vec<u8>, String), String> {
    let now = wall_clock();
    let file = crate::backup::export(settings, workouts, devices, store.runs(), now)?;
    let note = match file.unreadable {
        0 => String::new(),
        1 => " One stored run could not be read and is not in it.".to_owned(),
        n => format!(" {n} stored runs could not be read and are not in it."),
    };
    Ok((
        crate::backup::file_name(now, zone.offset_at(now)),
        file.bytes,
        note,
    ))
}

/// Where the updater's threads report to.
fn update_report(
    events: &UnboundedSender<Event>,
) -> impl Fn(crate::update::Report) + Clone + Send + use<> {
    let events = events.clone();
    move |report| {
        // As elsewhere: only a driver that is shutting down stops listening.
        let _ = events.send(Event::Update(report));
    }
}

/// Where the voice downloads and removals report to.
fn voice_report(
    events: &UnboundedSender<Event>,
) -> impl Fn(crate::model::voices::VoiceReport) + Clone + Send + use<> {
    let events = events.clone();
    move |report| {
        // As above.
        let _ = events.send(Event::Voice(report));
    }
}

/// Where the answer of a save goes: an event of `kind`, `note` added to where the file went.
fn saved_as(events: UnboundedSender<Event>, kind: FileKind, note: String) -> SaveDone {
    Box::new(move |saved| {
        let saved = saved.map(|result| result.map(|said| format!("{said}{note}")));
        // As elsewhere: only a driver that is shutting down stops listening.
        let _ = events.send(Event::Saved(kind, saved));
    })
}

/// The model's input for how a save of `kind` ended.
fn saved_input(kind: FileKind, saved: Option<Result<String, String>>) -> Input {
    match (kind, saved) {
        (kind, None) => Input::ExportCancelled(kind),
        (FileKind::CheckReport, Some(result)) => Input::Exported(result),
        (FileKind::DebugInfo, Some(result)) => Input::DebugExported(result),
        (FileKind::Run, Some(result)) => Input::RunExported(result),
        (FileKind::Data, Some(result)) => Input::DataExported(result),
        (FileKind::Workouts, Some(result)) => Input::WorkoutFile(FileAnswer::Exported(result)),
    }
}

/// The chooser's list from what was found in `folders`: names, times with their local offset,
/// sizes, and where it looked.
fn file_choices(found: Vec<Found>, folders: &[PathBuf], zone: &dyn Zone) -> FileChoices {
    let files = found
        .into_iter()
        .map(|found| {
            let modified = found.modified.and_then(SystemTime::unix_millis);
            FoundFile {
                name: found
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                path: found.path,
                utc_offset: modified.and_then(|at| zone.offset_at(at)),
                modified,
                bytes: found.bytes,
            }
        })
        .collect();
    FileChoices {
        files,
        folders: folders.iter().map(|f| f.display().to_string()).collect(),
    }
}

/// Gives every run stored without the offset of its start (files written before it was kept)
/// the platform's offset at that start: the offset in force then, daylight saving included.
/// Only the list in memory gets it; the files are left as they are.
fn fill_offsets(runs: &mut [crate::model::history::RunInfo], zone: &dyn Zone) {
    for run in runs.iter_mut().filter(|r| r.utc_offset.is_none()) {
        run.utc_offset = zone.offset_at(run.start);
    }
}

/// Says on stderr which run files were not listed.
fn report_runs(report: &crate::persist::runs::Report) {
    use crate::persist::runs::Problem;
    for (path, problem) in &report.problems {
        let path = path.display();
        match problem {
            Problem::Corrupt {
                error,
                backup: Some(backup),
            } => eprintln!(
                "fennecpace: run file {path} unreadable ({error}); moved to {}",
                backup.display()
            ),
            Problem::Corrupt {
                error,
                backup: None,
            } => {
                eprintln!("fennecpace: run file {path} unreadable ({error}) and could not be moved")
            }
            Problem::Newer { version } => eprintln!(
                "fennecpace: run file {path} has version {version}, newer than this FennecPace \
                 understands; left alone"
            ),
            Problem::Unreadable(error) => {
                eprintln!("fennecpace: run file {path} could not be read ({error})");
            }
            Problem::Duplicate => {
                eprintln!("fennecpace: run file {path} holds a run listed already; left alone");
            }
        }
    }
    if report.over_limit > 0 {
        eprintln!(
            "fennecpace: {} oldest runs beyond the limit are not listed; their files go with \
             the next saved run",
            report.over_limit
        );
    }
}
