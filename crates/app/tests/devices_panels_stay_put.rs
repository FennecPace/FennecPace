//! The Devices page keeps every panel in its place and at its size whatever a device does: the
//! real `AppWindow`, binding and driver thread, headless, with the simulated treadmill and the
//! simulated sensor. At a phone width and three desktop widths (touch and compact density) the
//! page is measured with nothing connected, with the sensor connected, with the simulated
//! treadmill in control as each machine it can stand for (full control, incline only, data
//! only), and in the states the simulator does not reach on its own or passes too fast to
//! catch: connecting, control refused, control not answered, link lost, a failed connect. Those
//! are written into the `Connection` global, measured in the same tick and put back, so the
//! model never sees them.
//!
//! Compared across all states: position and height of every panel, of the simulated treadmill's
//! card and of each device card's status chip slot.
//!
//! Then the Watch card (feature `foot-pod`) in each state it can show, written into
//! `Connection.watch` the same way: off, not available here, waiting for a treadmill, waiting for
//! the watch, connected, sending, permission needed (Allow), not available and failed (each with
//! a reason and Try again), and the phone's paired-watch hint with its limit line. The card may
//! grow while it is on (it is the last thing in the list), so here it is compared with the card
//! switched off: the card's own position, every panel and card of the wide layout, and on the
//! phone everything above the card (the panels after the list move down with it).
//!
//! Elements are found by their ids, which debug builds carry (see `build.rs`). The Slint
//! testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::ui::{
    AppWindow, Check, Connection, ControlResult, DeviceStatus, LinkState, Nav, Page, Watch,
    WatchTone,
};
use fennecpace::{Options, attach};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalSize};

const LIMIT: Duration = Duration::from_secs(90);
/// Window sizes (logical px): a phone, and desktop windows in touch density (1024, 1536) and
/// compact density (2000). Tall enough to hold the whole page unscrolled: only elements inside
/// the window are found.
const SIZES: [(f32, f32); 4] = [
    (360.0, 9000.0),
    (1024.0, 9000.0),
    (1536.0, 9000.0),
    (2000.0, 9000.0),
];
/// Panels of the wide layout, by id in `DevicesPage`.
const WIDE: [&str; 5] = ["list", "treadmill", "check", "machine", "heart"];
/// Panels of the phone layout.
const PHONE: [&str; 4] = [
    "phone-check",
    "phone-treadmill",
    "phone-machine",
    "phone-heart",
];
/// Rounding of the layout.
const SLACK: f32 = 0.5;
/// Name of the Watch card in a [`Layout`].
const WATCH_CARD: &str = "watch card";

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-devices-panels-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// No display to keep on in this test.
#[derive(Debug)]
struct NoScreen;

impl fennecpace::screen::ScreenKeeper for NoScreen {
    fn keep_on(&self, _on: bool) -> Result<(), String> {
        Ok(())
    }
}

/// Name, left, top and height of each measured element.
type Layout = Vec<(String, f32, f32, f32)>;

fn element(window: &AppWindow, id: &str) -> Vec<(f32, f32, f32)> {
    ElementHandle::find_by_element_id(window, id)
        .map(|e| {
            let at = e.absolute_position();
            let size = e.size();
            (at.x, at.y, size.height)
        })
        .filter(|&(_, _, h)| h > 0.0)
        .collect()
}

/// The panels of the layout in use, the simulated treadmill's card and the chip slots of the
/// two simulated cards; `None` until all are laid out.
fn measure(window: &AppWindow, phone: bool) -> Option<Layout> {
    let panels: &[&str] = if phone { &PHONE } else { &WIDE };
    let mut layout = Layout::new();
    for id in panels {
        let found = element(window, &format!("DevicesPage::{id}"));
        let &[(x, y, h)] = found.as_slice() else {
            return None;
        };
        layout.push(((*id).to_owned(), x, y, h));
    }
    let card = element(window, "DeviceSections::sim-treadmill");
    let &[(x, y, h)] = card.as_slice() else {
        return None;
    };
    layout.push(("simulated treadmill card".to_owned(), x, y, h));
    let mut slots = element(window, "DeviceCard::status-slot");
    // A stacked card has its status beside the name, in no slot of its own.
    if !slots.is_empty() && slots.len() != 2 {
        return None;
    }
    slots.sort_by(|a, b| a.1.total_cmp(&b.1));
    for (i, (x, y, h)) in slots.into_iter().enumerate() {
        layout.push((format!("status slot {i}"), x, y, h));
    }
    let watch = element(window, "DeviceSections::watch-card");
    let &[(x, y, h)] = watch.as_slice() else {
        return None;
    };
    layout.push((WATCH_CARD.to_owned(), x, y, h));
    Some(layout)
}

/// A state the page is measured in.
#[derive(Debug, Clone, Copy)]
enum State {
    Idle,
    SensorConnected,
    /// The simulated treadmill in control as this machine (0 full control, 1 incline only,
    /// 2 data only), the sensor still connected.
    Treadmill(i32),
    /// Written into the globals for one measurement.
    Forced(LinkState, ControlResult, DeviceStatus),
    /// The Watch card as [`watch`] `n`, written into the globals for one measurement.
    Watch(usize),
}

/// The Watch states, the first one (off) the one the others are compared with.
const WATCH_STATES: usize = 11;

/// Watch state `n` of [`WATCH_STATES`], as the model words it.
fn watch(n: usize) -> Watch {
    let (on, status, tone, action, reason) = match n {
        0 => (false, "Off", WatchTone::Off, "", ""),
        1 => (
            false,
            "Not available on this device yet",
            WatchTone::Off,
            "",
            "",
        ),
        2 => (true, "Waiting for a treadmill", WatchTone::Waiting, "", ""),
        3 => (true, "Waiting for the watch", WatchTone::Waiting, "", ""),
        4 => (true, "Watch connected", WatchTone::Connected, "", ""),
        5 => (true, "Sending speed", WatchTone::Sending, "", ""),
        6 => (true, "Permission needed", WatchTone::Attention, "Allow", ""),
        7 => (
            true,
            "Not available",
            WatchTone::Attention,
            "Try again",
            "Bluetooth is off",
        ),
        8 => (
            true,
            "Failed",
            WatchTone::Attention,
            "Try again",
            "advertising failed (code 3)",
        ),
        // Phone: the paired-watch hint, with the limit line under it.
        _ => (true, "Waiting for the watch", WatchTone::Waiting, "", ""),
    };
    let mut w = Watch {
        enabled: true,
        available: n != 1,
        on,
        status: status.into(),
        tone,
        action: action.into(),
        about: "Acts as a foot pod for a watch.".into(),
        reason: reason.into(),
        ..Watch::default()
    };
    if n >= 9 {
        w.hint_title = "Is the watch paired with this phone?".into();
        w.hint =
            "A device paired with this phone is connected but has not used the foot pod.".into();
        w.limit = "A watch that is paired with this phone through its own app cannot also use \
                   this phone as its foot pod."
            .into();
    }
    if n == 10 {
        // The longest reason line together with the hint.
        w.status = "Failed".into();
        w.tone = WatchTone::Attention;
        w.action = "Try again".into();
        w.reason = "the server could not be opened".into();
    }
    w
}

const STATES: [State; 10 + WATCH_STATES] = [
    State::Idle,
    State::SensorConnected,
    State::Treadmill(0),
    State::Forced(
        LinkState::Connecting,
        ControlResult::Pending,
        DeviceStatus::Connecting,
    ),
    State::Forced(
        LinkState::InControl,
        ControlResult::Refused,
        DeviceStatus::InControl,
    ),
    State::Forced(
        LinkState::InControl,
        ControlResult::TimedOut,
        DeviceStatus::InControl,
    ),
    State::Forced(
        LinkState::Lost,
        ControlResult::Pending,
        DeviceStatus::Reconnecting,
    ),
    State::Forced(
        LinkState::Disconnected,
        ControlResult::NotRequested,
        DeviceStatus::Failed,
    ),
    State::Treadmill(1),
    State::Treadmill(2),
    State::Watch(0),
    State::Watch(1),
    State::Watch(2),
    State::Watch(3),
    State::Watch(4),
    State::Watch(5),
    State::Watch(6),
    State::Watch(7),
    State::Watch(8),
    State::Watch(9),
    State::Watch(10),
];

fn enter(window: &AppWindow, state: State) {
    let connection = window.global::<Connection>();
    match state {
        State::Idle => {
            connection.invoke_disconnect("simulator".into());
            connection.invoke_disconnect("simulator-hr".into());
            window.global::<Check>().invoke_set_sim_profile(0);
        }
        State::SensorConnected => connection.invoke_connect("simulator-hr".into()),
        State::Treadmill(profile) => {
            // A new machine is built at the next connect; the model disconnects the old one.
            window.global::<Check>().invoke_set_sim_profile(profile);
        }
        State::Forced(..) | State::Watch(_) => {}
    }
}

/// The model's view of `state` has come back through the driver. `connected` records that the
/// simulated treadmill was connected (again) as the machine of this state.
fn entered(window: &AppWindow, state: State, waited: u32, connected: &mut bool) -> bool {
    let connection = window.global::<Connection>();
    let sensor = connection.get_heart_rate() > 0;
    match state {
        State::Idle => {
            !sensor
                && connection.get_link() == LinkState::Disconnected
                && connection.get_simulator_status() == DeviceStatus::Available
                && window.global::<Check>().get_sim_profile() == 0
        }
        State::SensorConnected => sensor,
        State::Treadmill(profile) => {
            let check = window.global::<Check>();
            if check.get_sim_profile() != profile {
                return false;
            }
            // Connect once the old machine is let go.
            if !*connected {
                if connection.get_simulator_status() == DeviceStatus::Available && waited > 3 {
                    connection.invoke_connect_simulator();
                    *connected = true;
                }
                return false;
            }
            let link = connection.get_link();
            sensor
                && connection.get_capabilities().known
                && if profile == 2 {
                    // Data only: no control point, so never in control.
                    link == LinkState::Connected
                } else {
                    link == LinkState::InControl
                        && connection.get_control_result() == ControlResult::Granted
                }
        }
        State::Forced(..) | State::Watch(_) => true,
    }
}

/// Writes Watch state `n`, measures, and puts the model's value back.
fn measure_watch(window: &AppWindow, phone: bool, n: usize) -> Option<Layout> {
    let connection = window.global::<Connection>();
    let saved = connection.get_watch();
    connection.set_watch(watch(n));
    let layout = measure(window, phone);
    connection.set_watch(saved);
    layout
}

/// Writes a forced state, measures, and puts the model's values back.
fn measure_forced(
    window: &AppWindow,
    phone: bool,
    link: LinkState,
    control: ControlResult,
    status: DeviceStatus,
) -> Option<Layout> {
    let connection = window.global::<Connection>();
    let saved = (
        connection.get_link(),
        connection.get_control_result(),
        connection.get_simulator_status(),
    );
    connection.set_link(link);
    connection.set_control_result(control);
    connection.set_simulator_status(status);
    let layout = measure(window, phone);
    connection.set_link(saved.0);
    connection.set_control_result(saved.1);
    connection.set_simulator_status(saved.2);
    layout
}

struct Walk {
    step: usize,
    waited: u32,
    connected: bool,
    done: bool,
    /// Per size, per state.
    layouts: Vec<Vec<Layout>>,
}

#[test]
fn devices_panels_stay_in_place_whatever_a_device_does() {
    let dir = temp_dir();
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&dir.join("settings.json"))),
            features: Some(
                "simulated-treadmill,machine-check,heart-rate-sensor,foot-pod".to_owned(),
            ),
            exporter: None,
            import_from: None,
            screen: Some(Arc::new(NoScreen)),
            speaker: None,
            foot_pod: None,
            zone: None,
            scanner: None,
        },
    )
    .expect("controller");
    window
        .window()
        .set_size(LogicalSize::new(SIZES[0].0, SIZES[0].1));
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Devices);

    let walk = Rc::new(RefCell::new(Walk {
        step: 0,
        waited: 0,
        connected: false,
        done: false,
        layouts: vec![Vec::new(); SIZES.len()],
    }));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let walk = Rc::clone(&walk);
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(30),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let mut walk = walk.borrow_mut();
                if !walk.done {
                    let size = walk.step / STATES.len();
                    let state = STATES[walk.step % STATES.len()];
                    let (width, height) = SIZES[size];
                    let phone = width < 600.0;
                    if walk.waited == 0 {
                        w.window().set_size(LogicalSize::new(width, height));
                        enter(&w, state);
                    }
                    walk.waited += 1;
                    let waited = walk.waited;
                    let layout = if waited <= 5 || !entered(&w, state, waited, &mut walk.connected)
                    {
                        None
                    } else if let State::Forced(link, control, status) = state {
                        measure_forced(&w, phone, link, control, status)
                    } else if let State::Watch(n) = state {
                        measure_watch(&w, phone, n)
                    } else {
                        measure(&w, phone)
                    };
                    if let Some(layout) = layout {
                        walk.layouts[size].push(layout);
                        walk.step += 1;
                        walk.waited = 0;
                        walk.connected = false;
                        walk.done = walk.step == SIZES.len() * STATES.len();
                    }
                }
                if walk.done || started.elapsed() > LIMIT {
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }
    slint::run_event_loop_until_quit().expect("event loop");
    drop(timer);
    controller.shut_down();
    let _ = std::fs::remove_dir_all(&dir);

    let walk = walk.borrow();
    assert!(
        walk.done,
        "stuck at size {} state {:?}",
        SIZES[walk.step / STATES.len()].0,
        STATES[walk.step % STATES.len()]
    );
    let mut failed = Vec::new();
    for (size, layouts) in walk.layouts.iter().enumerate() {
        let width = SIZES[size].0;
        let first = &layouts[0];
        println!("{width}: {first:?}");
        let watch_off = STATES
            .iter()
            .position(|s| matches!(s, State::Watch(0)))
            .map(|i| &layouts[i])
            .expect("the Watch card switched off is measured");
        let watch_top = watch_off
            .iter()
            .find(|e| e.0 == WATCH_CARD)
            .map(|e| e.2)
            .expect("the Watch card is measured");
        for (state, layout) in STATES.iter().zip(layouts) {
            if let State::Watch(n) = state {
                // The card itself keeps its place; everything else its place and size, except
                // on the phone what comes after the list (the card's growth pushes it down).
                for (a, b) in watch_off.iter().zip(layout) {
                    let card = a.0 == WATCH_CARD;
                    let above = !card && (width >= 600.0 || a.2 + a.3 <= watch_top + SLACK);
                    let moved = (a.1 - b.1).abs() > SLACK || (a.2 - b.2).abs() > SLACK;
                    let resized = (a.3 - b.3).abs() > SLACK;
                    if (card && moved) || (above && (moved || resized)) {
                        failed.push(format!(
                            "{width}: {} moved or resized with the watch in state {n}: {:?} -> {:?}",
                            a.0,
                            (a.1, a.2, a.3),
                            (b.1, b.2, b.3)
                        ));
                    }
                }
                continue;
            }
            for (a, b) in first.iter().zip(layout) {
                if (a.1 - b.1).abs() > SLACK
                    || (a.2 - b.2).abs() > SLACK
                    || (a.3 - b.3).abs() > SLACK
                {
                    failed.push(format!(
                        "{width}: {} moved or resized in {state:?}: {:?} -> {:?}",
                        a.0,
                        (a.1, a.2, a.3),
                        (b.1, b.2, b.3)
                    ));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
