//! "Scan codes" on a computer (Linux, Windows): the device transfer's scanner with a camera of
//! the computer, built in or on USB, in a sheet of the app's own window. It is the same
//! [`CodeScanner`] as a phone's: the model checks its refusals before it opens, every decoded
//! text goes through the same [`ScanDoor`] to the same collector, and the model's answer
//! ("2 of 3 scanned", why a code was not taken, the set complete) is shown in its status line.
//!
//! # Threads
//!
//! - The driver asks to open, answers and closes; none of it waits on the camera.
//! - A camera thread per opening lists the cameras, starts the chosen one, takes its pictures
//!   one after another and hands each to the sheet (which drops it while the last is still
//!   being drawn) and to the decoder (which drops it while the last is still being read): a
//!   slow decoder or screen never makes pictures queue up. It closes the camera on every way
//!   out, and a new opening waits for the last thread to end, so a camera is never started
//!   twice. A camera that gives no usable picture for some seconds is closed and the sheet
//!   says so.
//! - A decoder thread per started camera reads the codes of the newest picture
//!   ([`super::decode`]).
//!
//! # When the camera runs
//!
//! Only while the sheet is open: opened by "Scan codes", closed by the set being complete
//! (the model's answer), Cancel, Escape, or the app ending ([`CodeScanner::shutdown`], also
//! when the window is closed). Nothing captures in the background: whether there is a camera
//! is asked by listing them (which starts none) at start and each time the receive sheet
//! opens, so a camera plugged in later is offered without a restart and a computer without
//! one shows no dead button.
//!
//! # What is kept
//!
//! Nothing: a picture is drawn and read and dropped; a decoded text is handed on at once. The
//! session log gets the same notes as a phone's scanner, plus the camera's name and picture
//! size once each time one starts, and which trouble it had; never a picture or a link.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::scan::{Closed, CodeScanner, ScanAnswer, ScanEvent, Trouble};
use crate::ScanDoor;
use crate::camera::{CameraError, CameraInfo, Cameras, Capture, Frame};

pub mod sheet;

/// The status line while the camera looks for codes: the same words as a phone's scanner.
pub const HINT: &str = "Point the camera at the codes, one after another.";

/// No camera is listed.
pub const NO_CAMERA: &str = "No camera found. Connect a camera (built in or USB) and scan \
                             again, or paste the link of each code in the receive sheet.";

/// Another program has the camera.
pub const IN_USE: &str = "The camera is in use by another program. Close that program, then \
                          scan again.";

/// Windows' privacy setting does not let desktop apps use the camera.
pub const REFUSED_WINDOWS: &str = "Windows does not let FennecPace use the camera. Allow it in \
                                   Settings, Privacy & security, Camera: turn on Camera access \
                                   and Let desktop apps access your camera. Then scan again.";

/// Linux: the camera's device is not open to the user.
pub const REFUSED_LINUX: &str = "The system does not let FennecPace use the camera. Your user \
                                 needs access to the camera's device, usually by being in the \
                                 group video (sign out and in again after adding it). Then \
                                 scan again.";

/// The camera went away while scanning.
pub const LOST: &str = "The camera stopped while scanning: it was unplugged, switched off or \
                        taken by another program. The codes scanned so far are kept: scan again \
                        to go on.";

/// The camera gives nothing the app can read.
pub const FAILED: &str = "The camera gives no picture FennecPace can read. Try another camera, \
                          or paste the link of each code in the receive sheet.";

/// The camera gives its pictures only in formats the app cannot read.
pub const FORMAT: &str = "This camera gives its pictures only in a format FennecPace cannot \
                          read. Try another camera, or paste the link of each code in the \
                          receive sheet.";

/// Linux: the camera gives pictures only through PipeWire, and what reads them is missing.
pub const PROGRAMS: &str = "This camera needs GStreamer with its PipeWire plugin. Install the \
                            package gst-plugin-pipewire (Arch), gstreamer1.0-pipewire (Debian, \
                            Ubuntu) or pipewire-gstreamer (Fedora), then scan again.";

/// How long the scanner waits for the camera.
#[derive(Debug, Clone, Copy)]
struct Patience {
    /// For the next picture (some cameras take seconds to the first), and for the camera of
    /// the last scan to stop, before the sheet says that it does not work.
    picture: Duration,
    /// For the camera to stop at the app's end. The system takes it back from an ended
    /// program, so a stalled one is not waited for.
    stop: Duration,
}

const PATIENCE: Patience = Patience {
    picture: Duration::from_secs(10),
    stop: Duration::from_secs(2),
};

/// What the status line says for `trouble` on this computer.
#[must_use]
pub const fn trouble_text(trouble: Trouble) -> &'static str {
    match trouble {
        Trouble::NoCamera => NO_CAMERA,
        Trouble::InUse => IN_USE,
        Trouble::Refused => {
            if cfg!(windows) {
                REFUSED_WINDOWS
            } else {
                REFUSED_LINUX
            }
        }
        Trouble::Lost => LOST,
        Trouble::Format => FORMAT,
        Trouble::Programs => PROGRAMS,
        Trouble::Failed => FAILED,
    }
}

/// What the sheet shows. The picture comes on its own ([`ScanSheet::picture`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SheetState {
    /// The sheet is up.
    pub open: bool,
    /// The status line: [`HINT`], the model's answer, or the trouble.
    pub status: String,
    /// The camera cannot be used: the status line says why, Cancel reads Close.
    pub trouble: bool,
    /// Pictures are coming; before the first (and after trouble) the frame says so.
    pub live: bool,
    /// The cameras listed, by name; the chooser shows only with more than one.
    pub cameras: Vec<String>,
    /// The one in use.
    pub camera: usize,
}

/// The scanner's sheet: on screen, or a record in the tests. Called from any thread; no call
/// may wait for long.
pub trait ScanSheet: Send + Sync {
    /// Shows `state`.
    fn show(&self, state: &SheetState);

    /// Shows the newest picture; drops it while the last is still being drawn.
    fn picture(&self, frame: &Frame);
}

/// What the camera thread is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctl {
    /// Switch to this camera of the list.
    Choose(usize),
    /// Close the camera and end.
    Stop,
}

#[derive(Default)]
struct Inner {
    door: Option<ScanDoor>,
    sheet: Option<Arc<dyn ScanSheet>>,
    state: SheetState,
    /// Counts the openings and closings: a camera thread of an earlier opening changes
    /// nothing.
    generation: u64,
    /// The way to the camera thread while the sheet is open.
    session: Option<Sender<Ctl>>,
    /// The last camera thread, waited for before the next starts and at the end.
    worker: Option<JoinHandle<()>>,
    /// The camera chosen last, by id: taken again at the next opening.
    chosen: Option<String>,
    listing: bool,
    shut: bool,
}

struct Shared {
    cameras: Arc<dyn Cameras>,
    inner: Mutex<Inner>,
    available: AtomicBool,
    patience: Patience,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the sheet's state for the opening `generation`, if it is still the open one.
    fn update(&self, generation: u64, change: impl FnOnce(&mut SheetState)) -> bool {
        let mut inner = self.lock();
        if inner.generation != generation || inner.session.is_none() {
            return false;
        }
        change(&mut inner.state);
        if let Some(sheet) = &inner.sheet {
            sheet.show(&inner.state);
        }
        true
    }

    fn report(&self, event: ScanEvent) {
        let door = self.lock().door.clone();
        if let Some(door) = door {
            door.report(event);
        }
    }

    fn set_available(&self, available: bool) {
        self.available.store(available, Ordering::Relaxed);
        self.report(ScanEvent::Available(available));
    }

    /// The camera of the opening `generation` cannot be used: the sheet says why, the log
    /// notes it.
    fn trouble(&self, generation: u64, error: &CameraError) {
        let shown = self.update(generation, |state| {
            state.status = trouble_text(error.trouble).to_owned();
            state.trouble = true;
            state.live = false;
        });
        if shown {
            self.report(ScanEvent::Trouble(error.trouble, error.detail.clone()));
        }
    }
}

/// The computer's scanner. Cheap to clone: every clone is the same scanner.
#[derive(Clone)]
pub struct DesktopScanner {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for DesktopScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopScanner").finish_non_exhaustive()
    }
}

impl DesktopScanner {
    /// A scanner with `cameras`; it offers nothing until [`Self::connect`]ed and a camera is
    /// listed.
    #[must_use]
    pub fn new(cameras: Arc<dyn Cameras>) -> Self {
        Self::with_patience(cameras, PATIENCE)
    }

    fn with_patience(cameras: Arc<dyn Cameras>, patience: Patience) -> Self {
        Self {
            shared: Arc::new(Shared {
                cameras,
                inner: Mutex::new(Inner::default()),
                available: AtomicBool::new(false),
                patience,
            }),
        }
    }

    /// This computer's scanner, where it has a camera system (Linux, Windows).
    #[must_use]
    pub fn platform() -> Option<Self> {
        crate::camera::platform().map(Self::new)
    }

    /// Where it shows itself and where its codes go; then lists the cameras once.
    pub fn connect(&self, sheet: Arc<dyn ScanSheet>, door: ScanDoor) {
        {
            let mut inner = self.shared.lock();
            inner.sheet = Some(sheet);
            inner.door = Some(door);
        }
        self.recheck();
    }

    /// Cancel in the sheet.
    pub fn cancel(&self) {
        self.close(Closed::Cancelled);
    }

    /// Escape on the keyboard.
    pub fn escape(&self) {
        self.close(Closed::Escape);
    }

    /// The camera chooser: switch to camera `index` of the list.
    pub fn choose(&self, index: usize) {
        let mut inner = self.shared.lock();
        if index >= inner.state.cameras.len() || index == inner.state.camera {
            return;
        }
        if let Some(session) = &inner.session
            && session.send(Ctl::Choose(index)).is_ok()
        {
            inner.state.camera = index;
            inner.state.live = false;
            if let Some(sheet) = &inner.sheet {
                sheet.show(&inner.state);
            }
        }
    }

    /// Closes the sheet and tells the camera thread to close the camera.
    fn close(&self, why: Closed) {
        let mut inner = self.shared.lock();
        let Some(session) = inner.session.take() else {
            return;
        };
        let _ = session.send(Ctl::Stop);
        inner.generation += 1;
        inner.state.open = false;
        inner.state.live = false;
        inner.state.trouble = false;
        if let Some(sheet) = &inner.sheet {
            sheet.show(&inner.state);
        }
        if let Some(door) = &inner.door {
            door.report(ScanEvent::Closed(why));
        }
    }
}

impl CodeScanner for DesktopScanner {
    fn open(&self) -> Result<(), String> {
        let mut inner = self.shared.lock();
        if inner.shut {
            return Err("the app is closing".to_owned());
        }
        if inner.door.is_none() || inner.sheet.is_none() {
            return Err("the scanner is not connected to the window".to_owned());
        }
        if inner.session.is_some() {
            return Ok(());
        }
        inner.generation += 1;
        let generation = inner.generation;
        let (tx, rx) = mpsc::channel();
        let previous = inner.worker.take();
        let shared = Arc::clone(&self.shared);
        let worker = std::thread::Builder::new()
            .name("fennecpace-camera".to_owned())
            .spawn(move || run(&shared, generation, &rx, previous))
            .map_err(|e| format!("the camera thread could not start ({e})"))?;
        inner.worker = Some(worker);
        inner.session = Some(tx);
        inner.state.open = true;
        // What the last opening found may be unplugged by now.
        inner.state.cameras.clear();
        inner.state.camera = 0;
        inner.state.status = HINT.to_owned();
        inner.state.trouble = false;
        inner.state.live = false;
        if let Some(sheet) = &inner.sheet {
            sheet.show(&inner.state);
        }
        Ok(())
    }

    fn answer(&self, answer: &ScanAnswer) {
        {
            let mut inner = self.shared.lock();
            if inner.session.is_none() {
                return;
            }
            inner.state.status.clone_from(&answer.line);
            if let Some(sheet) = &inner.sheet {
                sheet.show(&inner.state);
            }
        }
        if answer.finish {
            self.close(Closed::Finished);
        }
    }

    fn available(&self) -> bool {
        self.shared.available.load(Ordering::Relaxed)
    }

    fn recheck(&self) {
        {
            let mut inner = self.shared.lock();
            if inner.shut || inner.listing || inner.session.is_some() || inner.door.is_none() {
                return;
            }
            inner.listing = true;
        }
        let shared = Arc::clone(&self.shared);
        let spawned = std::thread::Builder::new()
            .name("fennecpace-cameras".to_owned())
            .spawn(move || {
                let found = shared.cameras.list().is_ok_and(|list| !list.is_empty());
                shared.lock().listing = false;
                shared.set_available(found);
            });
        if spawned.is_err() {
            self.shared.lock().listing = false;
        }
    }

    fn shutdown(&self) {
        self.close(Closed::AppClosed);
        let worker = {
            let mut inner = self.shared.lock();
            inner.shut = true;
            inner.worker.take()
        };
        // The camera is closed before the app goes on ending, unless it does not answer.
        if let Some(worker) = worker {
            let started = Instant::now();
            while !worker.is_finished() {
                if started.elapsed() >= self.shared.patience.stop {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = worker.join();
        }
    }
}

/// How a run of pictures ended.
enum Next {
    Choose(usize),
    Stop,
    Failed(CameraError),
}

/// Waits for the camera thread's next order; a closed channel is Stop.
fn wait(ctl: &Receiver<Ctl>) -> Ctl {
    ctl.recv().unwrap_or(Ctl::Stop)
}

/// Waits for the camera thread of the last opening to end, so that no camera is started twice.
/// One that takes long is said in the sheet; the scan goes on once it has ended. `false`: told
/// to stop meanwhile (the last thread has ended then too).
fn wait_for_last(
    shared: &Shared,
    generation: u64,
    ctl: &Receiver<Ctl>,
    previous: JoinHandle<()>,
) -> bool {
    let started = Instant::now();
    let mut said = false;
    while !previous.is_finished() {
        match ctl.recv_timeout(Duration::from_millis(10)) {
            Ok(Ctl::Stop) | Err(RecvTimeoutError::Disconnected) => {
                let _ = previous.join();
                return false;
            }
            // No list to choose from yet: the camera is chosen once this one is made.
            Ok(Ctl::Choose(_)) | Err(RecvTimeoutError::Timeout) => {}
        }
        if !said && started.elapsed() >= shared.patience.picture {
            said = true;
            let error = CameraError::new(Trouble::Failed, "the last scan's camera does not stop");
            shared.trouble(generation, &error);
        }
    }
    let _ = previous.join();
    true
}

/// The camera thread of opening `generation`.
fn run(shared: &Shared, generation: u64, ctl: &Receiver<Ctl>, previous: Option<JoinHandle<()>>) {
    if let Some(previous) = previous
        && !wait_for_last(shared, generation, ctl, previous)
    {
        return;
    }
    let list = match shared.cameras.list() {
        Ok(list) if !list.is_empty() => list,
        listed => {
            let error = listed.err().unwrap_or_else(|| {
                CameraError::new(Trouble::NoCamera, "the system lists no camera")
            });
            shared.set_available(false);
            shared.trouble(generation, &error);
            wait(ctl);
            return;
        }
    };
    shared.set_available(true);
    let chosen = shared.lock().chosen.clone();
    let mut index = chosen
        .and_then(|id| list.iter().position(|c| c.id == id))
        .unwrap_or(0);
    let names: Vec<String> = list.iter().map(|c| c.name.clone()).collect();
    shared.update(generation, |state| {
        state.cameras = names;
        state.camera = index;
    });
    let mut opened = false;
    loop {
        let camera = &list[index];
        let next = match shared.cameras.open(camera) {
            Ok(capture) => {
                if !opened {
                    opened = true;
                    shared.report(ScanEvent::Opened);
                }
                shared.lock().chosen = Some(camera.id.clone());
                stream(shared, generation, camera, capture, ctl)
            }
            Err(error) => Next::Failed(error),
        };
        let order = match next {
            Next::Choose(i) => Ctl::Choose(i),
            Next::Stop => Ctl::Stop,
            Next::Failed(error) => {
                shared.trouble(generation, &error);
                wait(ctl)
            }
        };
        match order {
            Ctl::Choose(i) => index = i.min(list.len() - 1),
            Ctl::Stop => return,
        }
    }
}

/// Takes the pictures of a started camera until told otherwise or it fails; closes it.
fn stream(
    shared: &Shared,
    generation: u64,
    camera: &CameraInfo,
    mut capture: Box<dyn Capture>,
    ctl: &Receiver<Ctl>,
) -> Next {
    let (width, height) = capture.size();
    shared.report(ScanEvent::Started {
        camera: camera.name.clone(),
        width: u32::try_from(width).unwrap_or(u32::MAX),
        height: u32::try_from(height).unwrap_or(u32::MAX),
    });
    shared.update(generation, |state| {
        if state.trouble {
            state.status = HINT.to_owned();
        }
        state.trouble = false;
        state.live = false;
    });
    let (door, sheet) = {
        let inner = shared.lock();
        (inner.door.clone(), inner.sheet.clone())
    };
    let decoder = door.map(Decoder::start);
    let mut live = false;
    let mut seen = false;
    let mut last = Instant::now();
    let next = loop {
        match ctl.try_recv() {
            Ok(Ctl::Stop) | Err(TryRecvError::Disconnected) => break Next::Stop,
            Ok(Ctl::Choose(i)) => break Next::Choose(i),
            Err(TryRecvError::Empty) => {}
        }
        match capture.next_frame() {
            Ok(Some(frame)) => {
                seen = true;
                last = Instant::now();
                if !live {
                    live = shared.update(generation, |state| state.live = true);
                }
                if live && let Some(sheet) = &sheet {
                    sheet.picture(&frame);
                }
                if let Some(decoder) = &decoder {
                    decoder.offer(frame);
                }
            }
            Ok(None) if last.elapsed() < shared.patience.picture => {}
            Ok(None) => {
                let trouble = if seen { Trouble::Lost } else { Trouble::Failed };
                let waited = shared.patience.picture.as_secs();
                break Next::Failed(CameraError::new(
                    trouble,
                    format!("no usable picture for {waited} s"),
                ));
            }
            Err(error) => break Next::Failed(error),
        }
    };
    capture.close();
    if let Some(decoder) = decoder {
        decoder.stop();
    }
    next
}

/// The newest picture waiting to be read, and whether to end.
#[derive(Default)]
struct Slot {
    waiting: Mutex<(Option<Frame>, bool)>,
    ready: Condvar,
}

/// Reads the codes of the newest picture on a thread of its own; older pictures not yet
/// read are dropped.
struct Decoder {
    slot: Arc<Slot>,
    thread: Option<JoinHandle<()>>,
}

impl Decoder {
    fn start(door: ScanDoor) -> Self {
        let slot = Arc::new(Slot::default());
        let reader = Arc::clone(&slot);
        let thread = std::thread::Builder::new()
            .name("fennecpace-decode".to_owned())
            .spawn(move || {
                loop {
                    let frame = {
                        let mut waiting = reader
                            .waiting
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        loop {
                            if waiting.1 {
                                return;
                            }
                            if let Some(frame) = waiting.0.take() {
                                break frame;
                            }
                            waiting = reader
                                .ready
                                .wait(waiting)
                                .unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    if let Some(text) = super::decode::text(&frame) {
                        door.decoded(&text, Instant::now());
                    }
                }
            })
            .ok();
        Self { slot, thread }
    }

    fn offer(&self, frame: Frame) {
        self.slot
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0 = Some(frame);
        self.slot.ready.notify_one();
    }

    fn stop(mut self) {
        {
            let mut waiting = self
                .slot
                .waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            waiting.0 = None;
            waiting.1 = true;
        }
        self.slot.ready.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests;
