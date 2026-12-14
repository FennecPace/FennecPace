//! Shared by the window tests: a settings file of a user who agreed to the safety notice, as
//! after a first start, so the pages are not behind it. A fresh install shows it; its own test
//! (`safety_notice_sheet.rs`) starts without this file.

use std::path::{Path, PathBuf};

use fennecpace::model::safety_notice::VERSION;
use fennecpace::model::settings::Settings;
use fennecpace::persist;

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
