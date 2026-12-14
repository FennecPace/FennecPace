//! FennecPace desktop entry point.

// A release build on Windows is a GUI program: no console window opens next to the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), slint::PlatformError> {
    // A workout file to open (`fennecpace <path>`, a double click on the file). Any other
    // argument is ignored; none stops the start.
    #[cfg(any(windows, target_os = "linux"))]
    let file = fennecpace::handoff::file_argument(std::env::args_os().skip(1));
    #[cfg(not(any(windows, target_os = "linux")))]
    let file = None;
    fennecpace::run_with_file(file)
}
