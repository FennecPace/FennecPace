//! The computer's scanner sheet ("Scan codes" on Linux and Windows) keeps everything in place:
//! the picture's frame, the status line's slot, the chooser's slot and Cancel stand where they
//! stand while the camera starts, while it shows pictures, with one camera or two, and with
//! each trouble's text (which fits its slot). The chooser shows only with two cameras. Cancel
//! (Close in trouble) and Escape reach the scanner. Headless with the software renderer, in a
//! large and in a small desktop window.
//!
//! One test: one platform per process.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::rc::Rc;

use fennecpace::transfer::webcam::{
    FAILED, HINT, IN_USE, LOST, NO_CAMERA, REFUSED_LINUX, REFUSED_WINDOWS,
};
use fennecpace::ui::{AppWindow, CameraScan, Theme};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, ModelRc, SharedString, VecModel};

/// A desktop window, and a small one at the window's least height.
const SIZES: [(u32, u32); 2] = [(1536, 864), (1024, 600)];

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(Rc::clone(&self.0) as Rc<dyn WindowAdapter>)
    }
}

fn settle() {
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
    }
}

fn found(app: &AppWindow, label: &str, role: AccessibleRole) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(role))
        .collect()
}

fn one(app: &AppWindow, label: &str, role: AccessibleRole) -> ElementHandle {
    let mut all = found(app, label, role);
    assert_eq!(all.len(), 1, "{label:?}: {} found", all.len());
    all.remove(0)
}

fn at(element: &ElementHandle) -> (LogicalPosition, LogicalSize) {
    (element.absolute_position(), element.size())
}

/// One state of the sheet, as the scanner sets it.
struct State {
    name: &'static str,
    status: &'static str,
    trouble: bool,
    live: bool,
    cameras: usize,
}

const STATES: [State; 9] = [
    State {
        name: "starting",
        status: HINT,
        trouble: false,
        live: false,
        cameras: 1,
    },
    State {
        name: "scanning, two cameras",
        status: "2 of 3 scanned",
        trouble: false,
        live: true,
        cameras: 2,
    },
    State {
        name: "scanning",
        status: "1 of 8 scanned. This code belongs to another set: the codes scanned before were let go.",
        trouble: false,
        live: true,
        cameras: 1,
    },
    State {
        name: "no camera",
        status: NO_CAMERA,
        trouble: true,
        live: false,
        cameras: 0,
    },
    State {
        name: "in use",
        status: IN_USE,
        trouble: true,
        live: false,
        cameras: 2,
    },
    State {
        name: "refused (Windows)",
        status: REFUSED_WINDOWS,
        trouble: true,
        live: false,
        cameras: 2,
    },
    State {
        name: "refused (Linux)",
        status: REFUSED_LINUX,
        trouble: true,
        live: false,
        cameras: 1,
    },
    State {
        name: "lost",
        status: LOST,
        trouble: true,
        live: false,
        cameras: 1,
    },
    State {
        name: "failed",
        status: FAILED,
        trouble: true,
        live: false,
        cameras: 1,
    },
];

fn set(app: &AppWindow, state: &State) {
    let sheet = app.global::<CameraScan>();
    sheet.set_status(SharedString::from(state.status));
    sheet.set_trouble(state.trouble);
    sheet.set_live(state.live);
    let names: Vec<SharedString> = ["Integrated Camera", "USB Webcam"]
        .iter()
        .take(state.cameras)
        .map(|n| SharedString::from(*n))
        .collect();
    sheet.set_cameras(ModelRc::new(VecModel::from(names)));
    sheet.set_camera(0);
    if state.live {
        let picture = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(640, 480);
        sheet.set_picture(slint::Image::from_rgb8(picture));
    }
    settle();
}

#[test]
fn the_scanner_sheet_keeps_its_places_in_every_state() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    app.global::<Theme>().set_compact(false);
    let sheet = app.global::<CameraScan>();
    let heard = Rc::new(RefCell::new(Vec::<&'static str>::new()));
    let h = Rc::clone(&heard);
    sheet.on_cancel(move || h.borrow_mut().push("cancel"));
    let h = Rc::clone(&heard);
    sheet.on_escape(move || h.borrow_mut().push("escape"));

    for (width, height) in SIZES {
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));
        sheet.set_open(true);
        set(&app, &STATES[1]);
        let frame = at(&one(&app, "Camera picture", AccessibleRole::Image));
        let cancel = at(&one(&app, "Cancel", AccessibleRole::Button));
        let chooser = at(&one(&app, "Camera", AccessibleRole::Combobox));
        let size = format!("{width}x{height}");
        // Everything inside the window; the chooser above Cancel, below the picture.
        assert!(
            cancel.0.y + cancel.1.height <= height as f32,
            "{size}: Cancel inside the window at {cancel:?}"
        );
        assert!(
            frame.0.y >= 0.0 && frame.1.width >= 200.0,
            "{size}: {frame:?}"
        );
        assert!(
            (frame.1.width / frame.1.height - 4.0 / 3.0).abs() < 0.01,
            "{size}: a 4:3 frame"
        );
        assert!(chooser.0.y > frame.0.y + frame.1.height && chooser.0.y < cancel.0.y);

        for state in &STATES {
            set(&app, state);
            let what = format!("{size}, {}", state.name);
            assert_eq!(
                at(&one(&app, "Camera picture", AccessibleRole::Image)),
                frame,
                "{what}: the picture's frame"
            );
            let button = if state.trouble { "Close" } else { "Cancel" };
            assert_eq!(
                at(&one(&app, button, AccessibleRole::Button)),
                cancel,
                "{what}: {button}"
            );
            let choosers = found(&app, "Camera", AccessibleRole::Combobox);
            if state.cameras > 1 {
                assert_eq!(choosers.len(), 1, "{what}");
                assert_eq!(at(&choosers[0]), chooser, "{what}: the chooser");
            } else {
                assert!(choosers.is_empty(), "{what}: no chooser with one camera");
            }
            // The status line fits its slot: it ends above the chooser's slot.
            let status = one(&app, state.status, AccessibleRole::Text);
            let (top, size) = at(&status);
            assert!(
                top.y > frame.0.y + frame.1.height && top.y + size.height <= chooser.0.y,
                "{what}: the status line ({size:?} at {top:?}) runs into the chooser at {:?}",
                chooser.0
            );
        }

        // Cancel and Escape reach the scanner.
        set(&app, &STATES[0]);
        heard.borrow_mut().clear();
        one(&app, "Cancel", AccessibleRole::Button).invoke_accessible_default_action();
        settle();
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        settle();
        assert_eq!(*heard.borrow(), ["cancel", "escape"], "{size}");
        sheet.set_open(false);
        settle();
        assert!(found(&app, "Camera picture", AccessibleRole::Image).is_empty());
    }
}
