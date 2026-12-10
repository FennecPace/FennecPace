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
//! A heart-rate sensor is a second link with its own task ([`sensor`]), its own generation and
//! its own close signal. It never shares a task, a queue or a lock with the treadmill link, so
//! sensor I/O cannot delay a treadmill operation.

mod ble;
pub(crate) mod check;
mod link;
mod sensor;

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace_ble::{Adapter, Advertisement, BleTransport};
use fennecpace_core::session::UnixMillis;
use fennecpace_ftms::session::{Action, GattFailure};
use fennecpace_scan::abort::{Abort, AbortHandle};
use fennecpace_scan::sim::Profile;
use fennecpace_sim::{Effort, SimulatedHeartRateSensor};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::export::ReportExporter;
use crate::model::sensor::SensorId;
use crate::model::view::View;
use crate::model::{App, CloseOutcome, Command, DeviceId, GattResult, Input, SimOp, UiIntent};
use crate::persist::Store;
use crate::simulator::{SimDevice, apply_sensor};
use crate::sound::CuePlayer;

/// How often time moves for the model and the simulator.
pub const TICK: Duration = Duration::from_millis(100);

/// A message from the UI thread.
#[derive(Debug)]
pub enum Message {
    /// A user intent.
    Ui(UiIntent),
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
    sim: Option<SimDevice>,
    /// The simulated heart-rate sensor; it follows the simulated belt.
    sim_sensor: SimulatedHeartRateSensor,
    /// Dropping it closes the current sensor link.
    sensor_close: Option<oneshot::Sender<()>>,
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
    scan: Option<JoinHandle<()>>,
    queue: VecDeque<Input>,
    /// Cue sounds; never blocks.
    player: Box<dyn CuePlayer>,
}

/// Wall clock in ms since the Unix epoch; 0 if the clock is before it.
fn wall_clock() -> UnixMillis {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    UnixMillis(ms)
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

/// Runs the model until [`Message::Quit`] or until the sender is dropped. Calls `push` with
/// every new view and hands cue sounds to `player`. Blocks the calling thread; start it on a
/// thread of its own.
///
/// # Errors
///
/// The tokio runtime could not be built.
pub fn run<P: FnMut(View)>(
    app: App,
    store: Store,
    messages: UnboundedReceiver<Message>,
    push: P,
    player: Box<dyn CuePlayer>,
    exporter: std::sync::Arc<dyn ReportExporter>,
) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let (events, event_rx) = mpsc::unbounded_channel();
    let driver = Driver {
        app,
        store,
        push,
        events,
        link: None,
        generation: 0,
        sim: None,
        sim_sensor: SimulatedHeartRateSensor::new(),
        sensor_close: None,
        sensor_generation: 0,
        adapters: Vec::new(),
        seen: HashMap::new(),
        sim_profile: Profile::FullControl,
        check_abort: None,
        check_generation: 0,
        exporter,
        scan: None,
        queue: VecDeque::new(),
        player,
    };
    runtime.block_on(driver.main(messages, event_rx));
    Ok(())
}

impl<P: FnMut(View)> Driver<P> {
    async fn main(
        mut self,
        mut messages: UnboundedReceiver<Message>,
        mut events: UnboundedReceiver<Event>,
    ) {
        let mut ticker = tokio::time::interval(TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last = Instant::now();
        let mut close_reported = false;
        (self.push)(self.app.view());
        loop {
            tokio::select! {
                message = messages.recv() => match message {
                    Some(Message::Ui(intent)) => self.queue.push_back(Input::Ui(intent)),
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
                    self.queue.push_back(Input::Tick { elapsed, now: wall_clock() });
                }
            }
            while let Some(input) = self.queue.pop_front() {
                let commands = self.app.handle(input);
                for command in commands {
                    self.perform(command);
                }
            }
            if !close_reported && let Some(outcome) = self.app.close_outcome() {
                close_reported = true;
                report_close(outcome);
            }
            (self.push)(self.app.view());
        }
        // Dropping the links' senders makes their tasks disconnect.
        self.link = None;
        self.sensor_close = None;
        if let Some(check) = self.check_abort.take() {
            check.abort();
        }
        if let Some(scan) = self.scan.take() {
            scan.abort();
        }
    }

    /// The adapter that saw this device in the last scan.
    fn adapter_of(&self, id: &str) -> Option<Adapter> {
        let index = self.seen.get(id)?.adapter_index;
        self.adapters.iter().find(|a| a.index() == index).cloned()
    }

    /// Ends the running check, if any: its link closes and what it still reports is outdated.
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
                    generation,
                    abort,
                    events,
                ));
            }
            DeviceId::Ble(id) => {
                let found = self.adapter_of(&id).zip(self.seen.get(&id).cloned());
                let Some((adapter, advertisement)) = found else {
                    self.queue
                        .push_back(Input::CheckFailed("scan again to find it".to_owned()));
                    return;
                };
                tokio::spawn(check::run_bluetooth(
                    adapter,
                    advertisement,
                    generation,
                    abort,
                    events,
                ));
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
                    self.start_link(transport);
                    self.queue.push_back(Input::LinkUp);
                }
                // An outdated connection is dropped here, which closes it.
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
        }
    }

    fn start_link<T>(&mut self, transport: T)
    where
        T: fennecpace_ftms::transport::Transport + Send + 'static,
    {
        let (operations, rx) = mpsc::unbounded_channel();
        tokio::spawn(link::run(
            transport,
            self.generation,
            rx,
            self.events.clone(),
        ));
        self.link = Some(LinkHandle { operations });
    }

    fn perform(&mut self, command: Command) {
        match command {
            Command::Gatt(action) => self.gatt(action),
            Command::PlayCue(cue, volume) => self.player.play(cue, volume),
            Command::Connect(DeviceId::Simulator) => {
                self.generation = self.generation.wrapping_add(1);
                self.link = None;
                let profile = self.sim_profile;
                let device = self
                    .sim
                    .get_or_insert_with(|| SimDevice::new(profile.config()));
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
                self.generation = self.generation.wrapping_add(1);
                self.link = None;
                let adapter = self.adapter_of(&id);
                let Some(adapter) = adapter else {
                    self.queue
                        .push_back(Input::ConnectFailed("scan again to find it".to_owned()));
                    return;
                };
                let events = self.events.clone();
                let generation = self.generation;
                tokio::spawn(async move {
                    let event = match ble::connect(adapter, id).await {
                        Ok(transport) => Event::BleConnected(generation, transport),
                        Err(reason) => Event::Input(generation, Input::ConnectFailed(reason)),
                    };
                    // A closed receiver means the driver is shutting down; nobody is left to tell.
                    let _ = events.send(event);
                });
            }
            Command::Disconnect => {
                // The link task disconnects when its sender is dropped. The model already
                // knows; later events of this link are outdated.
                self.generation = self.generation.wrapping_add(1);
                self.link = None;
            }
            Command::StartScan => {
                if self.scan.is_none() {
                    let events = self.events.clone();
                    self.scan = Some(tokio::spawn(async move {
                        // As above: only a driver that is shutting down stops listening.
                        let _ = events.send(Event::ScanDone(ble::scan().await));
                    }));
                }
            }
            Command::StopScan => {
                if let Some(scan) = self.scan.take() {
                    scan.abort();
                }
            }
            Command::ConnectSensor(id) => self.connect_sensor(id),
            Command::DisconnectSensor => {
                // The task disconnects when its close sender is dropped; later events of this
                // link are outdated.
                self.sensor_generation = self.sensor_generation.wrapping_add(1);
                self.sensor_close = None;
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
                if let Err(error) = self.store.save(&settings) {
                    eprintln!("fennecpace: settings not saved: {error}");
                }
            }
            Command::SaveWorkouts(list) => {
                if let Err(error) = self.store.save_workouts(&list) {
                    eprintln!("fennecpace: workouts not saved: {error}");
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
            Command::ExportReport {
                file_name,
                contents,
            } => {
                let result = self.exporter.export(&file_name, &contents);
                self.queue.push_back(Input::Exported(result));
            }
        }
    }

    /// Starts a sensor link next to the treadmill's. Never touches the treadmill link.
    fn connect_sensor(&mut self, id: SensorId) {
        self.sensor_generation = self.sensor_generation.wrapping_add(1);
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
                let adapter = self.adapter_of(&id);
                let Some(adapter) = adapter else {
                    self.queue.push_back(Input::SensorConnectFailed(
                        "scan again to find it".to_owned(),
                    ));
                    return;
                };
                tokio::spawn(async move {
                    match ble::connect(adapter, id).await {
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
