//! The computer's scanner with a camera made of pictures: rendered codes go through the
//! decoder, the door and the model's collector to the import's confirmation, the answers come
//! back into the sheet, and the camera is opened only by the sheet and closed on every way out.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use super::*;
use crate::Message;
use crate::model::tests::{Rig, agreed, running_free};
use crate::model::types::{Command, UiIntent};
use crate::model::{App, settings::Settings};
use crate::transfer::decode::scene::{Scene, picture};
use crate::transfer::qr::Qr;
use crate::transfer::tests::sample_workouts;

const LIMIT: Duration = Duration::from_secs(30);

/// What the fake camera does at its `n`-th picture (from 1).
#[derive(Clone)]
enum Step {
    Frame(Frame),
    Nothing,
    Fail(Trouble),
}

type Script = Arc<dyn Fn(&str, usize) -> Step + Send + Sync>;

#[derive(Debug, Default)]
struct Log {
    listed: usize,
    opened: Vec<String>,
    closed: Vec<String>,
    taken: usize,
}

/// Cameras whose pictures come from a script.
struct FakeCameras {
    cameras: Mutex<Vec<CameraInfo>>,
    refuse: Mutex<Option<Trouble>>,
    script: Mutex<Script>,
    log: Arc<Mutex<Log>>,
}

impl std::fmt::Debug for FakeCameras {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FakeCameras")
    }
}

fn camera(id: &str, name: &str) -> CameraInfo {
    CameraInfo {
        id: id.to_owned(),
        name: name.to_owned(),
    }
}

impl FakeCameras {
    fn new(cameras: Vec<CameraInfo>, script: Script) -> Arc<Self> {
        Arc::new(Self {
            cameras: Mutex::new(cameras),
            refuse: Mutex::new(None),
            script: Mutex::new(script),
            log: Arc::default(),
        })
    }

    fn log(&self) -> std::sync::MutexGuard<'_, Log> {
        self.log.lock().expect("log")
    }
}

impl Cameras for FakeCameras {
    fn list(&self) -> Result<Vec<CameraInfo>, CameraError> {
        self.log().listed += 1;
        Ok(self.cameras.lock().expect("cameras").clone())
    }

    fn open(&self, camera: &CameraInfo) -> Result<Box<dyn Capture>, CameraError> {
        if let Some(trouble) = *self.refuse.lock().expect("refuse") {
            return Err(CameraError::new(trouble, "refused by the test"));
        }
        self.log().opened.push(camera.id.clone());
        Ok(Box::new(FakeCapture {
            id: camera.id.clone(),
            n: 0,
            script: Arc::clone(&self.script.lock().expect("script")),
            log: Arc::clone(&self.log),
        }))
    }
}

struct FakeCapture {
    id: String,
    n: usize,
    script: Script,
    log: Arc<Mutex<Log>>,
}

impl Capture for FakeCapture {
    fn size(&self) -> (usize, usize) {
        (640, 480)
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, CameraError> {
        std::thread::sleep(Duration::from_millis(2));
        self.n += 1;
        self.log.lock().expect("log").taken += 1;
        match (self.script)(&self.id, self.n) {
            Step::Frame(frame) => Ok(Some(frame)),
            Step::Nothing => Ok(None),
            Step::Fail(trouble) => Err(CameraError::new(trouble, "failed in the test")),
        }
    }

    fn close(self: Box<Self>) {
        self.log.lock().expect("log").closed.push(self.id.clone());
    }
}

/// The sheet as a record of its states and a count of its pictures.
#[derive(Default)]
struct Record {
    states: Mutex<Vec<SheetState>>,
    pictures: AtomicUsize,
}

impl ScanSheet for Record {
    fn show(&self, state: &SheetState) {
        self.states.lock().expect("states").push(state.clone());
    }

    fn picture(&self, _frame: &Frame) {
        self.pictures.fetch_add(1, Ordering::Relaxed);
    }
}

impl Record {
    fn last(&self) -> SheetState {
        self.states
            .lock()
            .expect("states")
            .last()
            .cloned()
            .unwrap_or_default()
    }

    fn statuses(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for state in self.states.lock().expect("states").iter() {
            if out.last() != Some(&state.status) {
                out.push(state.status.clone());
            }
        }
        out
    }
}

/// The scanner, its sheet, the model (with the scanner offered) and the way between them.
struct Bench {
    scanner: DesktopScanner,
    cameras: Arc<FakeCameras>,
    sheet: Arc<Record>,
    rig: Rig,
    rx: tokio::sync::mpsc::UnboundedReceiver<Message>,
    events: Vec<ScanEvent>,
    links: usize,
}

impl Bench {
    fn new(cameras: Vec<CameraInfo>, script: Script) -> Self {
        Self::with_rig(cameras, script, fresh_rig())
    }

    fn with_rig(cameras: Vec<CameraInfo>, script: Script, rig: Rig) -> Self {
        Self::with_patience(cameras, script, rig, PATIENCE)
    }

    fn with_patience(
        cameras: Vec<CameraInfo>,
        script: Script,
        mut rig: Rig,
        patience: Patience,
    ) -> Self {
        let fake = FakeCameras::new(cameras, script);
        let scanner =
            DesktopScanner::with_patience(Arc::clone(&fake) as Arc<dyn Cameras>, patience);
        let sheet = Arc::new(Record::default());
        let (door, rx) = ScanDoor::for_tests();
        rig.app = std::mem::replace(&mut rig.app, App::new(Settings::default(), None))
            .with_code_scanner(false);
        scanner.connect(Arc::clone(&sheet) as Arc<dyn ScanSheet>, door);
        let mut bench = Self {
            scanner,
            cameras: fake,
            sheet,
            rig,
            rx,
            events: Vec::new(),
            links: 0,
        };
        // The listing at the start says whether "Scan codes" is offered.
        bench.until("the first listing", |b| {
            b.events
                .iter()
                .any(|e| matches!(e, ScanEvent::Available(_)))
        });
        bench
    }

    /// Hands what the door got to the model, and the model's orders to the scanner, as the
    /// driver does.
    fn pump(&mut self) {
        while let Ok(message) = self.rx.try_recv() {
            let Message::Ui(intent) = message else {
                continue;
            };
            match &intent {
                UiIntent::Scanner(event) => self.events.push(event.clone()),
                UiIntent::ScannedLink(_) => self.links += 1,
                _ => {}
            }
            self.ui(intent);
        }
    }

    fn ui(&mut self, intent: UiIntent) {
        self.rig.commands.clear();
        self.rig.ui(intent);
        for command in std::mem::take(&mut self.rig.commands) {
            match command {
                Command::OpenScanner => self.scanner.open().expect("opens"),
                Command::ScanAnswer(answer) => self.scanner.answer(&answer),
                Command::RecheckScanner => self.scanner.recheck(),
                _ => {}
            }
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(started.elapsed() < LIMIT, "waited for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn scan_codes(&mut self) {
        self.ui(UiIntent::ScanCodes);
        assert!(self.sheet.last().open, "the sheet opened");
    }

    /// Waits until the camera opened as often as it was closed: none is left running.
    fn until_closed(&mut self) {
        self.until("the camera closed", |b| {
            let log = b.cameras.log();
            log.opened.len() == log.closed.len()
        });
        // And nothing is taken from it any more.
        let taken = self.cameras.log().taken;
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(
            self.cameras.log().taken,
            taken,
            "no picture after the close"
        );
    }

    fn closed(&self) -> Vec<Closed> {
        self.events
            .iter()
            .filter_map(|e| match e {
                ScanEvent::Closed(why) => Some(*why),
                _ => None,
            })
            .collect()
    }
}

fn fresh_rig() -> Rig {
    let mut rig = Rig::new(fennecpace_sim::SimConfig::full_control());
    rig.app = App::new(agreed(Settings::default()), None);
    rig
}

fn webcam() -> Vec<CameraInfo> {
    vec![camera("/dev/video0", "Integrated Camera")]
}

/// The links of another device's settings and `workouts` workouts.
fn links(workouts: usize) -> Vec<String> {
    crate::transfer::encode(&Settings::default(), &sample_workouts(workouts))
        .expect("fits")
        .links
        .iter()
        .map(|l| l.expose().to_owned())
        .collect()
}

/// The picture of `text` as the camera sees a screen: 640x480, `module` pixels a module.
fn seen(text: &str, module: f64) -> Frame {
    let qr = Qr::encode(text).expect("fits a code");
    picture(
        &qr,
        &Scene {
            width: 640,
            height: 480,
            turn: 3.0,
            tilt: 0.05,
            dark: 30,
            light: 220,
            ..Scene::clean(module)
        },
    )
}

fn blank() -> Frame {
    Frame::grey(640, 480, vec![180; 640 * 480]).expect("sized")
}

/// Shows `frames` one after another, each for `hold` pictures, then nothing more.
fn film(frames: Vec<Frame>, hold: usize) -> Script {
    Arc::new(move |_, n| {
        frames
            .get((n - 1) / hold)
            .map_or(Step::Nothing, |f| Step::Frame(f.clone()))
    })
}

#[test]
fn codes_seen_by_the_camera_are_collected_and_end_in_the_import_offer() {
    let codes = links(130);
    assert_eq!(codes.len(), 3, "three pages");
    // First round: page 2 too small to read; then the pages come round again.
    let round_one = [
        seen(&codes[0], 3.0),
        blank(),
        seen(&codes[1], 1.2),
        blank(),
        seen(&codes[2], 3.0),
        blank(),
    ];
    let round_two = [seen(&codes[0], 3.0), blank(), seen(&codes[1], 3.0)];
    let frames: Vec<Frame> = round_one.into_iter().chain(round_two).collect();
    let mut bench = Bench::new(webcam(), film(frames, 40));
    assert!(bench.rig.view().transfer.scan_offered, "a camera is listed");
    assert!(bench.cameras.log().opened.is_empty(), "listing starts none");

    bench.scan_codes();
    bench.until("the set to be complete", |b| b.rig.view().data.confirm_open);
    bench.until_closed();

    let statuses = bench.sheet.statuses();
    assert_eq!(
        statuses,
        [HINT, "1 of 3 scanned", "2 of 3 scanned", "All 3 scanned"],
        "{statuses:?}"
    );
    // Page 1 came twice and was taken once; page 2 was read only in the second round.
    assert_eq!(
        bench.links, 4,
        "the code in view goes on once a time it is shown"
    );
    assert!(!bench.sheet.last().open, "the sheet closed by itself");
    assert_eq!(bench.closed(), [Closed::Finished]);
    assert!(bench.events.contains(&ScanEvent::Opened));
    assert!(bench.events.contains(&ScanEvent::Started {
        camera: "Integrated Camera".to_owned(),
        width: 640,
        height: 480
    }));
    let view = bench.rig.view();
    assert_eq!(view.data.confirm_counts, "130 workouts");
    let data = bench.rig.codes_read.clone().expect("read");
    assert_eq!(data.workouts, sample_workouts(130));
    assert!(
        bench.sheet.pictures.load(Ordering::Relaxed) > 0,
        "the picture was shown"
    );
}

#[test]
fn pictures_without_a_code_of_the_app_change_nothing() {
    let half = {
        let qr = Qr::encode(&links(0)[0]).expect("fits");
        picture(
            &qr,
            &Scene {
                width: 640,
                height: 480,
                cut: 0.5,
                ..Scene::clean(3.0)
            },
        )
    };
    let frames = vec![
        blank(),
        seen("WIFI:S:home;T:WPA;P:secret;;", 4.0),
        half,
        seen("https://example.com/fennecpace://data?1", 3.0),
    ];
    let mut bench = Bench::new(webcam(), film(frames, 10));
    bench.scan_codes();
    bench.until("all pictures to be taken", |b| b.cameras.log().taken > 45);
    // Let the decoder finish its last picture.
    std::thread::sleep(Duration::from_millis(300));
    bench.pump();
    assert_eq!(bench.links, 0, "nothing went to the collector");
    assert_eq!(bench.sheet.last().status, HINT);
    assert!(!bench.sheet.last().trouble);
    assert_eq!(bench.rig.view().transfer.receive_count, 0);
    assert!(bench.rig.view().notices.toasts.is_empty());
    bench.scanner.cancel();
    bench.until_closed();
}

#[test]
fn each_trouble_of_the_camera_is_said_in_the_sheet_and_noted() {
    let cases = [
        (Trouble::InUse, IN_USE),
        (Trouble::Refused, trouble_text(Trouble::Refused)),
        (Trouble::Lost, LOST),
        (Trouble::Format, FORMAT),
        (Trouble::Programs, PROGRAMS),
        (Trouble::Failed, FAILED),
    ];
    for (trouble, text) in cases {
        let mut bench = Bench::new(webcam(), film(vec![blank()], 1000));
        *bench.cameras.refuse.lock().expect("refuse") = Some(trouble);
        bench.scan_codes();
        bench.until("the trouble", |b| b.sheet.last().trouble);
        let state = bench.sheet.last();
        assert!(state.open, "{trouble:?}: the sheet stays open and says why");
        assert_eq!(state.status, text);
        assert!(!state.live);
        assert!(
            bench
                .events
                .iter()
                .any(|e| matches!(e, ScanEvent::Trouble(t, _) if *t == trouble)),
            "{trouble:?}: {:?}",
            bench.events
        );
        // The app says it in the sheet only: no notice with a phone's words.
        assert!(bench.rig.view().notices.toasts.is_empty(), "{trouble:?}");
        bench.scanner.cancel();
        bench.until_closed();
        assert_eq!(bench.closed(), [Closed::Cancelled]);
    }

    // Lost while scanning: pictures first, then the camera goes.
    let script: Script = Arc::new(|_, n| {
        if n < 20 {
            Step::Frame(blank())
        } else {
            Step::Fail(Trouble::Lost)
        }
    });
    let mut bench = Bench::new(webcam(), script);
    bench.scan_codes();
    bench.until("the camera to go", |b| b.sheet.last().trouble);
    assert_eq!(bench.sheet.last().status, LOST);
    assert_eq!(
        bench.cameras.log().closed.len(),
        1,
        "closed after it failed"
    );
    bench.scanner.cancel();
    bench.until_closed();
}

const SHORT: Patience = Patience {
    picture: Duration::from_millis(150),
    stop: Duration::from_millis(150),
};

#[test]
fn a_camera_without_a_usable_picture_is_said_after_a_bounded_time_and_closed() {
    // Never a picture, and one that stops after some.
    for (pictures, text) in [(0, FAILED), (20, LOST)] {
        let script: Script = Arc::new(move |_, n| {
            if n <= pictures {
                Step::Frame(blank())
            } else {
                Step::Nothing
            }
        });
        let mut bench = Bench::with_patience(webcam(), script, fresh_rig(), SHORT);
        bench.scan_codes();
        bench.until("the trouble", |b| b.sheet.last().trouble);
        assert_eq!(bench.sheet.last().status, text);
        assert!(bench.sheet.last().open);
        assert_eq!(bench.cameras.log().closed.len(), 1, "let go at once");
        bench.scanner.cancel();
        bench.until_closed();
    }
}

#[test]
fn a_camera_that_does_not_answer_holds_up_neither_the_end_nor_the_next_scan() {
    let stuck = Arc::new(AtomicBool::new(true));
    let held = Arc::clone(&stuck);
    let script: Script = Arc::new(move |_, _| {
        while held.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
        }
        Step::Frame(blank())
    });
    let mut bench = Bench::with_patience(webcam(), script, fresh_rig(), SHORT);
    bench.scan_codes();
    bench.until("the camera", |b| b.cameras.log().taken == 1);
    bench.scanner.cancel();

    // The next scan says that the camera does not work, and starts no second one.
    bench.scan_codes();
    bench.until("the trouble", |b| b.sheet.last().trouble);
    assert_eq!(bench.sheet.last().status, FAILED);
    assert_eq!(bench.cameras.log().opened.len(), 1);
    // Once it answers the scan goes on by itself.
    stuck.store(false, Ordering::Relaxed);
    bench.until("pictures", |b| b.sheet.last().live);
    assert_eq!(bench.sheet.last().status, HINT);
    assert_eq!(bench.cameras.log().closed.len(), 1);

    // Stuck again at the app's end.
    stuck.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(20));
    let started = Instant::now();
    bench.scanner.shutdown();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(bench.cameras.log().closed.len(), 1, "not waited for");
    stuck.store(false, Ordering::Relaxed);
    bench.until_closed();
}

#[test]
fn without_a_camera_nothing_is_offered_and_a_camera_plugged_in_later_is() {
    let mut bench = Bench::new(Vec::new(), film(vec![blank()], 1000));
    assert!(!bench.rig.view().transfer.scan_offered, "no dead button");
    assert_eq!(bench.events, [ScanEvent::Available(false)]);

    // Unplugged after the listing, the sheet says so when it opens.
    bench.scanner.open().expect("opens");
    bench.until("no camera", |b| b.sheet.last().trouble);
    assert_eq!(bench.sheet.last().status, NO_CAMERA);
    bench.scanner.cancel();
    bench.pump();

    // Plugged in: the receive sheet asks again and offers it.
    *bench.cameras.cameras.lock().expect("cameras") = webcam();
    bench.ui(UiIntent::ReceiveData);
    bench.until("the camera", |b| b.rig.view().transfer.scan_offered);
    assert!(bench.cameras.log().opened.is_empty(), "listing starts none");
}

#[test]
fn the_camera_is_closed_on_every_way_out_and_runs_only_while_the_sheet_is_open() {
    for way in [Closed::Cancelled, Closed::Escape, Closed::AppClosed] {
        let mut bench = Bench::new(webcam(), film(vec![blank()], 100_000));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            bench.cameras.log().taken,
            0,
            "{way:?}: nothing before the sheet"
        );
        bench.scan_codes();
        bench.until("pictures", |b| b.cameras.log().taken > 5);
        match way {
            Closed::Cancelled => bench.scanner.cancel(),
            Closed::Escape => bench.scanner.escape(),
            _ => bench.scanner.shutdown(),
        }
        if way == Closed::AppClosed {
            // The app's end waits for the camera to be closed.
            let log = bench.cameras.log();
            assert_eq!(log.closed.len(), log.opened.len(), "closed before the end");
        }
        bench.until_closed();
        assert!(!bench.sheet.last().open);
        assert_eq!(bench.closed(), [way]);
        assert_eq!(bench.cameras.log().opened.len(), 1, "{way:?}");
    }

    // After the app's end nothing opens any more.
    let bench = Bench::new(webcam(), film(vec![blank()], 100_000));
    bench.scanner.shutdown();
    assert!(bench.scanner.open().is_err());
    std::thread::sleep(Duration::from_millis(50));
    assert!(bench.cameras.log().opened.is_empty());
}

#[test]
fn a_second_camera_can_be_chosen_and_is_taken_again_next_time() {
    let cameras = vec![
        camera("/dev/video0", "Integrated Camera"),
        camera("/dev/video2", "USB Webcam"),
    ];
    let mut bench = Bench::new(cameras, film(vec![blank()], 100_000));
    bench.scan_codes();
    bench.until("the list", |b| b.sheet.last().cameras.len() == 2);
    assert_eq!(
        bench.sheet.last().cameras,
        ["Integrated Camera", "USB Webcam"]
    );
    bench.until("pictures", |b| b.cameras.log().taken > 3);
    bench.scanner.choose(1);
    bench.until("the second camera", |b| b.cameras.log().opened.len() == 2);
    assert_eq!(
        bench.cameras.log().closed,
        ["/dev/video0"],
        "the first closed first"
    );
    assert_eq!(bench.sheet.last().camera, 1);
    bench.until("its start", |b| {
        b.events
            .iter()
            .any(|e| matches!(e, ScanEvent::Started { camera, .. } if camera == "USB Webcam"))
    });
    bench.scanner.cancel();
    bench.until_closed();

    bench.scan_codes();
    bench.until("a camera", |b| b.cameras.log().opened.len() == 3);
    assert_eq!(bench.cameras.log().opened[2], "/dev/video2");
    bench.scanner.cancel();
    bench.until_closed();
    // "Opened" once each opening of the sheet, not each camera.
    let opened = bench
        .events
        .iter()
        .filter(|e| **e == ScanEvent::Opened)
        .count();
    assert_eq!(opened, 2);
}

#[test]
fn refused_receiving_never_opens_the_camera() {
    for (name, rig) in [
        ("run open", running_free()),
        ("connected", Rig::connected()),
    ] {
        let mut bench = Bench::with_rig(webcam(), film(vec![blank()], 1000), rig);
        bench.ui(UiIntent::ScanCodes);
        assert!(!bench.sheet.last().open, "{name}");
        std::thread::sleep(Duration::from_millis(50));
        bench.pump();
        assert!(bench.cameras.log().opened.is_empty(), "{name}");
        assert_eq!(bench.cameras.log().taken, 0, "{name}");
    }
}

#[test]
fn an_answer_after_the_close_and_a_second_open_change_nothing() {
    let mut bench = Bench::new(webcam(), film(vec![blank()], 100_000));
    bench.scan_codes();
    assert!(bench.scanner.open().is_ok(), "already open");
    bench.until("pictures", |b| b.cameras.log().taken > 3);
    assert_eq!(bench.cameras.log().opened.len(), 1);
    bench.scanner.cancel();
    let states = bench.sheet.states.lock().expect("states").len();
    bench.scanner.answer(&ScanAnswer {
        line: "1 of 2 scanned".to_owned(),
        finish: false,
    });
    assert_eq!(bench.sheet.states.lock().expect("states").len(), states);
    bench.until_closed();
}
