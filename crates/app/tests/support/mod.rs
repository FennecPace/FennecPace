//! Shared by the window tests: the set-up of the app, finding elements and, in [`render`],
//! drawing without a screen. Each test program takes what it needs.
//!
//! [`agreed`] makes a settings file of a user who agreed to the safety notice, as
//! after a first start, so the pages are not behind it. A fresh install shows it; its own test
//! (`safety_notice_sheet.rs`) starts without this file.

#![allow(dead_code, reason = "each test program uses a part of it")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use fennecpace::Options;
use fennecpace::model::safety_notice::VERSION;
use fennecpace::model::settings::Settings;
use fennecpace::persist;
use fennecpace::ui::AppWindow;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle as _, LogicalPosition, LogicalSize};

pub mod render;

/// Speed limit the tests run with, 0.01 km/h: their own number, whatever the app starts with.
pub const CAP_SPEED: u16 = 1200;

/// Writes the default settings with the notice agreed to and the tests' own speed limit at
/// `path` (its folder made first) and returns the path, for `Options::settings_path`.
pub fn agreed(path: &Path) -> PathBuf {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("settings folder");
    }
    let settings = Settings {
        safety_notice: VERSION,
        cap_speed: CAP_SPEED,
        ..Settings::default()
    };
    persist::save(path, &settings).expect("settings written");
    path.to_path_buf()
}

/// A new empty folder for the test named `tag`.
pub fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("fennecpace-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// The app with its settings in `dir`, the notice agreed to, and nothing of the host behind it.
/// A test names what it needs besides and takes the rest from here.
pub fn options(dir: &Path) -> Options {
    Options {
        settings_path: Some(agreed(&dir.join("settings.json"))),
        features: None,
        exporter: None,
        import_from: None,
        screen: Some(Arc::new(NoScreen)),
        speaker: None,
        foot_pod: None,
        zone: None,
        scanner: None,
    }
}

/// Never touches the host's screen.
#[derive(Debug)]
pub struct NoScreen;

impl fennecpace::screen::ScreenKeeper for NoScreen {
    fn keep_on(&self, _on: bool) -> Result<(), String> {
        Ok(())
    }
}

/// A system voice that is there and says nothing.
#[derive(Debug)]
pub struct Voices;

impl fennecpace::speech::Speaker for Voices {
    fn available(&self) -> bool {
        true
    }

    fn voices(&self) -> bool {
        true
    }

    fn speak(&self, _text: &str) -> Result<(), String> {
        Ok(())
    }

    fn stop(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Difference in layout that counts as none, in logical pixels.
pub const SLACK: f32 = 0.5;

/// Every element with this label and role.
pub fn all(app: &AppWindow, label: &str, role: AccessibleRole) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(role))
        .collect()
}

/// Those of [`all`] that take up room, so are on screen.
pub fn visible(app: &AppWindow, label: &str, role: AccessibleRole) -> Vec<ElementHandle> {
    let mut found = all(app, label, role);
    found.retain(|e| e.size().width > 0.0 && e.size().height > 0.0);
    found
}

/// The one element with this label and role.
pub fn one(app: &AppWindow, label: &str, role: AccessibleRole) -> ElementHandle {
    let mut found = all(app, label, role);
    assert_eq!(found.len(), 1, "{role:?} {label:?}");
    found.remove(0)
}

/// Position and size of an element.
pub fn at(element: &ElementHandle) -> (LogicalPosition, LogicalSize) {
    (element.absolute_position(), element.size())
}

/// Left, top, right and bottom of an element.
pub fn rect(e: &ElementHandle) -> (f32, f32, f32, f32) {
    let (p, s) = (e.absolute_position(), e.size());
    (p.x, p.y, p.x + s.width, p.y + s.height)
}

/// A left click at `at`.
pub fn click(window: &AppWindow, at: LogicalPosition) {
    let w = window.window();
    w.dispatch_event(WindowEvent::PointerMoved { position: at });
    w.dispatch_event(WindowEvent::PointerPressed {
        position: at,
        button: PointerEventButton::Left,
    });
    w.dispatch_event(WindowEvent::PointerReleased {
        position: at,
        button: PointerEventButton::Left,
    });
}
