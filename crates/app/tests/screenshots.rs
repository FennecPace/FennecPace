//! Takes the pictures of the help page: the real app with the simulated treadmill, drawn by
//! the software renderer without a display, written as PNG files into
//! `FENNECPACE_RENDER_DIR` (default: the system's temporary folder). Run it after a change of
//! the user interface (about six minutes, the simulated belt runs in real time):
//!
//! ```text
//! FENNECPACE_RENDER_DIR=help/images \
//!     cargo test -p fennecpace --test screenshots -- --ignored --nocapture
//! ```
//!
//! `FENNECPACE_PICTURES=route` takes only those of a route (half a minute). Their map is loaded
//! from OpenStreetMap, as a user's would be. `FENNECPACE_PICTURES=sync` takes only the pages of
//! the Sync sheet, with invented data; the help page does not use them, so they are not taken
//! with the others.
//!
//! The text is drawn in the system's sans-serif font; phones use Roboto.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use fennecpace::ui::{
    AppWindow, Check, CheckStage, Connection, DataSync, Device, DeviceKind, DeviceStatus, History,
    LinkState, Nav, Notices, Page, Run, RunMode, RunSummary, SafetyNotice, Settings, SimConsole,
    SyncError, SyncGroup, SyncPage, SyncRow, Workouts,
};
use fennecpace::{Options, attach, persist};
use fennecpace_core::workout::model::{Workout, WorkoutId};
use i_slint_backend_testing::ElementHandle;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, EventLoopError, LogicalPosition, Model, ModelRc, PhysicalSize, VecModel,
};

/// A phone, in logical pixels and pixels per logical pixel.
const PHONE: (u32, u32, f32) = (412, 892, 2.0);
/// A desktop window.
const DESKTOP: (u32, u32, f32) = (1440, 860, 1.25);
/// Longest wait for one state of the app: the test of a treadmill takes a few minutes.
const LIMIT: Duration = Duration::from_secs(400);

type Event = Box<dyn FnOnce() + Send>;

/// What the app's threads hand to the window's thread.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<VecDeque<Event>>>);

impl EventLoopProxy for Events {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: Event) -> Result<(), EventLoopError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(event);
        Ok(())
    }
}

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    events: Events,
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(Rc::clone(&self.window) as Rc<dyn WindowAdapter>)
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(self.events.clone()))
    }
}

struct Camera {
    app: AppWindow,
    window: Rc<MinimalSoftwareWindow>,
    events: Events,
    out: PathBuf,
}

impl Camera {
    /// One turn of the event loop.
    fn turn(&self) {
        loop {
            let next = self
                .events
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            let Some(event) = next else { break };
            event();
        }
        slint::platform::update_timers_and_animations();
        std::thread::sleep(Duration::from_millis(5));
    }

    /// Lets the app run for this long.
    fn run(&self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.turn();
        }
    }

    /// Lets the app run until `state` holds.
    fn until(&self, what: &str, state: impl Fn(&AppWindow) -> bool) {
        let end = Instant::now() + LIMIT;
        while !state(&self.app) {
            assert!(Instant::now() < end, "waited too long for: {what}");
            self.turn();
        }
    }

    fn size(&self, (width, height, scale): (u32, u32, f32)) -> PhysicalSize {
        let pixels = |logical: u32| (logical as f32 * scale).round() as u32;
        let size = PhysicalSize::new(pixels(width), pixels(height));
        self.app
            .window()
            .dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        self.window.set_size(size);
        // The pointer out of the way, so nothing shows as hovered.
        self.app.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(width as f32 - 1.0, 1.0),
        });
        self.run(Duration::from_millis(700));
        size
    }

    /// Draws the window at this size into `<name>.png`.
    fn take(&self, name: &str, size: (u32, u32, f32)) {
        let size = self.size(size);
        // The buttons of the simulator's console: no user has them.
        let console = self.app.global::<SimConsole>();
        let shown = console.get_visible();
        console.set_visible(false);
        let mut pixels =
            vec![PremultipliedRgbaColor::default(); (size.width * size.height) as usize];
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, size.width as usize);
        });
        console.set_visible(shown);
        let path = self.out.join(format!("{name}.png"));
        write_png(&path, size, &pixels);
        println!("{}", path.display());
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).expect("small").to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    let mut crc = flate2::Crc::new();
    crc.update(&body);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

fn write_png(path: &Path, size: PhysicalSize, pixels: &[PremultipliedRgbaColor]) {
    // Each row as the difference to the one above: much smaller for flat areas.
    let width = size.width as usize;
    let mut above = vec![0_u8; width * 3];
    let mut raw = Vec::with_capacity(pixels.len() * 3 + size.height as usize);
    for row in pixels.chunks(width) {
        let line: Vec<u8> = row.iter().flat_map(|p| [p.red, p.green, p.blue]).collect();
        raw.push(2);
        raw.extend(line.iter().zip(&above).map(|(a, b)| a.wrapping_sub(*b)));
        above = line;
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    z.write_all(&raw).expect("compress");
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = Vec::new();
    head.extend_from_slice(&size.width.to_be_bytes());
    head.extend_from_slice(&size.height.to_be_bytes());
    head.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    chunk(&mut out, b"IDAT", &z.finish().expect("compress"));
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out).expect("write png");
}

/// A run around a city park with hills, as a file from a watch.
fn park_loop() -> String {
    use std::fmt::Write as _;
    const CORNERS: [(f64, f64); 17] = [
        (40.7681, -73.9808),
        (40.7663, -73.9768),
        (40.7668, -73.9733),
        (40.7700, -73.9712),
        (40.7740, -73.9680),
        (40.7790, -73.9648),
        (40.7850, -73.9597),
        (40.7900, -73.9558),
        (40.7950, -73.9524),
        (40.7982, -73.9528),
        (40.7992, -73.9560),
        (40.7978, -73.9596),
        (40.7930, -73.9620),
        (40.7880, -73.9665),
        (40.7820, -73.9705),
        (40.7760, -73.9745),
        (40.7715, -73.9780),
    ];
    let mut out = "<gpx><trk><name>Park loop</name><trkseg>".to_owned();
    for i in 0..=340_usize {
        let (leg, share) = (i / 20, (i % 20) as f64 / 20.0);
        let (a, b) = (CORNERS[leg % 17], CORNERS[(leg + 1) % 17]);
        let at = i as f64 / 340.0 * std::f64::consts::TAU;
        let height = 30.0 + 9.0 * (at * 3.0).sin() + 12.0 * at.sin();
        let _ = write!(
            out,
            "<trkpt lat=\"{}\" lon=\"{}\"><ele>{height}</ele>\
             <time>2026-01-01T09:{:02}:{:02}Z</time></trkpt>",
            a.0 + (b.0 - a.0) * share,
            a.1 + (b.1 - a.1) * share,
            i * 8 / 60,
            i * 8 % 60,
        );
    }
    out + "</trkseg></trk></gpx>"
}

/// A workout on a route: in the editor and during the run.
fn pictures_of_a_route(camera: &Camera) {
    let app = &camera.app;
    let (run, workouts) = (app.global::<Run>(), app.global::<Workouts>());
    app.global::<Nav>().set_page(Page::Workouts);
    workouts.invoke_select(0);
    camera.until("the route", |w| w.global::<Workouts>().get_route().visible);
    camera.size(DESKTOP);
    camera.take("route-desktop-line", DESKTOP);
    workouts.invoke_load_map();
    camera.run(Duration::from_secs(6));
    camera.take("route-desktop", DESKTOP);
    app.global::<Nav>().set_workout_editor(true);
    camera.size(PHONE);
    camera.run(Duration::from_secs(3));
    camera.take("route", PHONE);
    workouts.invoke_select(1);
    let long = (PHONE.0, 2 * PHONE.1, PHONE.2);
    camera.size(long);
    camera.run(Duration::from_secs(1));
    // A tap on the second step in the profile marks it there, on the map and in the list.
    let position = slint::LogicalPosition::new(110.0, 400.0);
    let button = slint::platform::PointerEventButton::Left;
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        app.window().dispatch_event(event);
        camera.run(Duration::from_millis(300));
    }
    camera.take("route-per-km", long);
    // "Go to step" brings it to the top of the page.
    let go = ElementHandle::find_by_accessible_label(app, "Go to step")
        .next()
        .expect("the button");
    go.invoke_accessible_default_action();
    camera.run(Duration::from_secs(1));
    camera.take("route-per-km-step", long);
    camera.size(DESKTOP);
    camera.run(Duration::from_secs(4));
    // There the list scrolls to the step by itself.
    let position = slint::LogicalPosition::new(890.0, 370.0);
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        app.window().dispatch_event(event);
        camera.run(Duration::from_millis(300));
    }
    camera.take("route-per-km-desktop", DESKTOP);
    workouts.invoke_select(0);
    camera.size(PHONE);
    camera.run(Duration::from_secs(1));
    workouts.invoke_start_selected();
    camera.until("the start question", |w| {
        w.global::<Notices>().get_start_confirm().visible
    });
    camera.take("route-start", PHONE);
    app.global::<Notices>().invoke_confirm_start();
    camera.until("the workout", |w| {
        w.global::<Run>().get_mode() == RunMode::Workout
    });
    run.invoke_start_belt();
    camera.until("the belt", |w| w.global::<SimConsole>().get_running());
    run.invoke_request_speed(1100);
    camera.run(Duration::from_secs(20));
    camera.take("route-run", PHONE);
    camera.size(DESKTOP);
    camera.run(Duration::from_secs(4));
    camera.take("route-run-desktop", DESKTOP);
    run.invoke_toggle_whole_route();
    run.invoke_request_incline(10);
    camera.run(Duration::from_secs(4));
    camera.take("route-run-whole", DESKTOP);
    end_run(camera);
    run.invoke_finish_run();
}

/// A picture that looks like a QR code and holds nothing.
fn pretend_code() -> slint::Image {
    const SIDE: u32 = 41;
    let mut pixels = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(SIDE, SIDE);
    for (at, pixel) in (0_u32..).zip(pixels.make_mut_slice()) {
        let (x, y) = (at % SIDE, at / SIDE);
        let inside = (4..SIDE - 4).contains(&x) && (4..SIDE - 4).contains(&y);
        let dark = inside && (x * 7 + y * 11 + x * y) % 5 < 2;
        *pixel = if dark {
            slint::Rgb8Pixel::new(0, 0, 0)
        } else {
            slint::Rgb8Pixel::new(255, 255, 255)
        };
    }
    slint::Image::from_rgb8(pixels)
}

/// The pages of the Sync sheet.
fn pictures_of_sync(camera: &Camera) {
    let app = &camera.app;
    let sync = app.global::<DataSync>();
    let row = |title: &str, note: &str| SyncRow {
        starts: SyncGroup::None,
        title: title.into(),
        note: note.into(),
    };
    app.global::<Nav>().set_page(Page::Settings);
    app.global::<Settings>().set_page_tab(4);
    sync.set_offered(true);
    sync.set_can_open(true);
    sync.set_scan_offered(true);
    sync.set_fill_address("https://sync.example".into());
    sync.set_page(SyncPage::Connect);
    sync.set_error(SyncError::Address);
    sync.set_error_text(
        "The server does not answer. Is it on, and can this device reach it?".into(),
    );
    camera.take("sync-connect-desktop", DESKTOP);
    camera.take("sync-connect", PHONE);

    sync.set_error(SyncError::None);
    sync.set_error_text("".into());
    sync.set_recovery("ABCD EFGH JKLM NPQR STUV WXYZ 2".into());
    sync.set_page(SyncPage::Recovery);
    camera.take("sync-recovery-desktop", DESKTOP);

    sync.set_connected(true);
    sync.set_signed_in(true);
    sync.set_account("alex".into());
    sync.set_server("https://sync.example".into());
    let status = "12 workouts, 34 runs and your settings. Last synced today, 09:41.";
    sync.set_headline("Everything is synced".into());
    sync.set_in_step(true);
    sync.set_status(status.into());
    sync.set_row(format!("Everything is synced. {status}").into());
    sync.set_page(SyncPage::Overview);
    camera.take("sync-overview-desktop", DESKTOP);
    camera.take("sync-overview", PHONE);
    sync.set_page(SyncPage::Closed);
    app.global::<Nav>().set_page(Page::Workouts);
    camera.take("sync-button-desktop", DESKTOP);
    camera.take("sync-button-workouts", PHONE);
    app.global::<Nav>().set_page(Page::History);
    camera.take("sync-button-history", PHONE);
    app.global::<History>()
        .set_runs(ModelRc::new(VecModel::from(vec![RunSummary::default()])));
    camera.take("sync-button-history-360", (360, 780, 2.0));
    sync.set_trouble(true);
    camera.take("sync-button-trouble-desktop", DESKTOP);
    sync.set_trouble(false);
    let question = [
        "Raise the speed limit?",
        "Another device raised it to 18.0 km/h. Here it is 16.0 km/h. What you choose applies to \
         every device.",
        "Raise to 18.0 km/h",
        "Keep 16.0 km/h",
    ];
    sync.set_question(ModelRc::new(VecModel::from(
        question.map(slint::SharedString::from).to_vec(),
    )));
    sync.set_can_answer(true);
    sync.set_headline("Needs your answer".into());
    sync.set_in_step(false);
    sync.set_status("Last synced today, 09:41.".into());
    sync.set_trouble(true);
    camera.take("sync-question-desktop", DESKTOP);
    camera.take("sync-question", PHONE);

    sync.set_question(ModelRc::default());
    sync.set_trouble(false);
    sync.set_code(pretend_code());
    sync.set_code_text("ABCD EFGH JKLM".into());
    sync.set_code_left("9:41".into());
    sync.set_page(SyncPage::AddDevice);
    camera.take("sync-add-device-desktop", DESKTOP);

    sync.set_loaded(true);
    sync.set_devices(ModelRc::new(VecModel::from(vec![
        SyncRow {
            starts: SyncGroup::Apps,
            ..row("Desk", "Linux, this device")
        },
        row("Phone", "Android, last here today, 09:12"),
        SyncRow {
            starts: SyncGroup::Browsers,
            ..row("Firefox on Linux", "Last here today, 08:40")
        },
    ])));
    sync.set_page(SyncPage::Devices);
    camera.take("sync-devices-desktop", DESKTOP);
    camera.take("sync-devices", PHONE);

    sync.set_gone(ModelRc::new(VecModel::from(vec![
        row("Hills", "Deleted today, 08:55"),
        row("Run, Mon 28 Dec, 5.20 km", "Deleted Tue 29 Dec, 19:30"),
    ])));
    sync.set_page(SyncPage::Trash);
    camera.take("sync-deleted-desktop", DESKTOP);
    sync.set_page(SyncPage::Closed);
}

/// Stops the run and closes its summary.
fn end_run(camera: &Camera) {
    camera.app.global::<Run>().invoke_stop();
    camera.until("the belt stopped", |w| {
        w.global::<Run>().get_mode() == RunMode::None && w.global::<Run>().get_finished().visible
    });
}

#[test]
#[ignore = "writes the pictures of the help page; run with --ignored"]
fn pictures_of_the_help_page() {
    let out = std::env::var_os("FENNECPACE_RENDER_DIR").map_or_else(std::env::temp_dir, |dir| {
        // Relative to the workspace, where the command is typed.
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(dir)
    });
    std::fs::create_dir_all(&out).expect("folder");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let events = Events::default();
    slint::platform::set_platform(Box::new(Headless {
        window: Rc::clone(&window),
        events: events.clone(),
    }))
    .expect("platform");
    let only = |what: &str| std::env::var_os("FENNECPACE_PICTURES").is_some_and(|v| v == what);
    let (only_route, only_sync) = (only("route"), only("sync"));
    let home = std::env::temp_dir().join(format!("fennecpace-pictures-{}", std::process::id()));
    if only_route {
        let route = fennecpace::gpx::parse(&park_loop(), "park").expect("a route");
        let run = route.workouts.into_iter().next().expect("a track");
        let workout = |id, name: &str, blocks| Workout {
            id: WorkoutId::from_u128(id),
            name: name.to_owned(),
            blocks,
        };
        let workouts = [
            workout(1, &run.name, run.blocks.expect("steps")),
            workout(2, "Park loop per km", run.paced.expect("times").by_piece),
        ];
        persist::workouts::save(&home.join("workouts.json"), &workouts).expect("saved");
    }
    let app = AppWindow::new().expect("window");
    let controller = attach(
        &app,
        Options {
            // A fresh install, so the safety notice shows first.
            settings_path: Some(home.join("settings.json")),
            features: Some("simulated-treadmill".to_owned()),
            exporter: None,
            import_from: None,
            screen: None,
            speaker: None,
            foot_pod: None,
            zone: None,
            scanner: None,
        },
    )
    .expect("controller");
    app.show().expect("shown");
    let camera = Camera {
        app,
        window,
        events,
        out,
    };
    let app = &camera.app;
    let nav = app.global::<Nav>();
    let run = app.global::<Run>();
    let check = app.global::<Check>();
    let connection = app.global::<Connection>();

    camera.size(PHONE);
    camera.until("the safety notice", |w| {
        w.global::<SafetyNotice>().get_shown()
    });
    camera.take("safety-notice", PHONE);
    app.global::<SafetyNotice>().invoke_agree_clicked();
    camera.until("the notice closed", |w| {
        !w.global::<SafetyNotice>().get_shown()
    });

    if only_sync {
        pictures_of_sync(&camera);
        controller.shut_down();
        return;
    }

    if only_route {
        connection.invoke_connect_simulator();
        camera.until("control of the treadmill", |w| {
            w.global::<Connection>().get_link() == LinkState::InControl
                && w.global::<Connection>().get_capabilities().known
        });
        pictures_of_a_route(&camera);
        controller.shut_down();
        return;
    }

    // Settings.
    nav.set_page(Page::Settings);
    // Data is higher than the phone, so its last row, Export debug info, is in the picture.
    for (tab, name, height) in [
        (3, "settings-treadmill", PHONE.1),
        (4, "settings-data", 1240),
    ] {
        app.global::<Settings>().set_page_tab(tab);
        camera.take(name, (PHONE.0, height, PHONE.2));
    }
    app.global::<Settings>().set_page_tab(5);
    app.global::<Settings>().set_developer_open(true);
    app.global::<Settings>()
        .invoke_set_feature("run-log".into(), true);
    // Higher than the phone, so the row under Developer is in the picture.
    camera.take("settings-session-log", (PHONE.0, 1120, PHONE.2));
    app.global::<Settings>()
        .invoke_set_feature("run-log".into(), false);
    app.global::<Settings>().set_developer_open(false);

    // Devices and the check.
    nav.set_page(Page::Devices);
    // As after a scan beside a treadmill.
    let found = connection.get_devices();
    connection.set_simulator_enabled(false);
    connection.set_devices(ModelRc::new(VecModel::from(vec![Device {
        id: "treadmill".into(),
        name: "My treadmill".into(),
        detail: "Treadmill".into(),
        kind: DeviceKind::Treadmill,
        status: DeviceStatus::Available,
        ..Device::default()
    }])));
    connection.set_has_treadmill(true);
    camera.take("devices", (PHONE.0, 1010, PHONE.2));
    connection.set_devices(found);
    connection.set_has_treadmill(false);
    connection.set_simulator_enabled(true);
    check.invoke_check_device("simulator".into());
    camera.until("the question before the belt moves", |w| {
        w.global::<Check>().get_stage() == CheckStage::TestConfirm
    });
    camera.take("control-test", PHONE);
    check.invoke_confirm_control_test();
    camera.until("the result of the test", |w| {
        w.global::<Check>().get_stage() == CheckStage::Result
    });
    camera.take("check-result", PHONE);
    check.invoke_close();
    camera.until("the check closed", |w| !w.global::<Check>().get_open());

    // A free run.
    connection.invoke_connect_simulator();
    camera.until("control of the treadmill", |w| {
        w.global::<Connection>().get_link() == LinkState::InControl
            && w.global::<Connection>().get_capabilities().known
            && w.global::<SimConsole>().get_visible()
    });
    run.invoke_start_free_run();
    camera.until("the free run", |w| {
        w.global::<Run>().get_mode() == RunMode::Free
    });
    run.invoke_start_belt();
    camera.until("the belt", |w| w.global::<SimConsole>().get_running());
    run.invoke_request_speed(800);
    camera.run(Duration::from_secs(30));
    run.invoke_request_speed(950);
    camera.run(Duration::from_secs(20));
    run.invoke_request_incline(20);
    camera.run(Duration::from_secs(15));
    camera.take("free-run", PHONE);
    end_run(&camera);
    camera.take("run-summary", PHONE);
    run.invoke_finish_run();

    // A workout from the templates.
    let workouts = app.global::<Workouts>();
    nav.set_page(Page::Workouts);
    workouts.invoke_show_templates(true);
    camera.until("the templates", |w| {
        w.global::<Workouts>().get_workouts().row_count() > 0
    });
    for (index, workout) in workouts.get_workouts().iter().enumerate() {
        println!("{index} {}", workout.name);
    }
    workouts.invoke_select(0);
    camera.take("workouts", PHONE);
    workouts.invoke_start_selected();
    camera.until("the start question", |w| {
        w.global::<Notices>().get_start_confirm().visible
    });
    app.global::<Notices>().invoke_confirm_start();
    camera.until("the workout", |w| {
        w.global::<Run>().get_mode() == RunMode::Workout
    });
    run.invoke_start_belt();
    camera.run(Duration::from_secs(25));
    run.invoke_skip_step();
    camera.run(Duration::from_secs(25));
    camera.take("workout", PHONE);
    camera.take("workout-desktop", DESKTOP);
    end_run(&camera);
    run.invoke_finish_run();
    controller.shut_down();
}
