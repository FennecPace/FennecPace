//! FennecPace desktop entry point.

// A release build on Windows is a GUI program: no console window opens next to the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), slint::PlatformError> {
    fennecpace::run()
}
