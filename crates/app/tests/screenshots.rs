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
    AppWindow, Check, CheckStage, Connection, Device, DeviceKind, DeviceStatus, LinkState, Nav,
    Notices, Page, Run, RunMode, SafetyNotice, Settings, SimConsole, Workouts,
};
use fennecpace::{Options, attach};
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
    let app = AppWindow::new().expect("window");
    let controller = attach(
        &app,
        Options {
            // In memory: a fresh install, so the safety notice shows first.
            settings_path: None,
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

    camera.size(PHONE);
    camera.until("the safety notice", |w| {
        w.global::<SafetyNotice>().get_shown()
    });
    camera.take("safety-notice", PHONE);
    app.global::<SafetyNotice>().invoke_agree_clicked();
    camera.until("the notice closed", |w| {
        !w.global::<SafetyNotice>().get_shown()
    });

    // Settings.
    nav.set_page(Page::Settings);
    for (tab, name) in [(3, "settings-treadmill"), (4, "settings-data")] {
        app.global::<Settings>().set_page_tab(tab);
        camera.take(name, PHONE);
    }
    app.global::<Settings>().set_page_tab(5);
    app.global::<Settings>().set_developer_open(true);
    app.global::<Settings>()
        .invoke_set_feature("run-log".into(), true);
    // Higher than the phone, so the row under Developer is in the picture.
    camera.take("settings-session-log", (PHONE.0, 1040, PHONE.2));
    app.global::<Settings>()
        .invoke_set_feature("run-log".into(), false);
    app.global::<Settings>().set_developer_open(false);

    // Devices and the check.
    nav.set_page(Page::Devices);
    // As after a scan beside a treadmill.
    let connection = app.global::<Connection>();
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
