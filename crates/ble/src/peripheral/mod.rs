//! The computer as a Bluetooth foot pod: a GATT server with the Running Speed and Cadence
//! service and a connectable advertisement, so that a sports watch can add the computer as a
//! foot pod sensor and record speed and distance from it. btleplug only connects to devices;
//! this module is the peripheral side, on Linux through BlueZ over D-Bus, on Windows through
//! WinRT.
//!
//! The same table, values, control point answers, client limit and diagnostics notes as the
//! Android server (`android/app/src/main/kotlin/io/fennecpace/app/FootPodServer.kt`), so that
//! both platforms behave alike and their session logs read alike.
//!
//! - [`table`]: the services and characteristics and their values. Pure.
//! - [`server`]: what the pod answers and when it reports what, as a state machine without a
//!   bus: requests in, answers and effects out, time passed in. Pure and tested.
//! - [`errors`]: a D-Bus error name as a state for the status line ("not available: ...",
//!   "failed: ..."), and an answer of the server as a D-Bus error. Pure.
//! - [`adapter`]: which adapter to use, from what BlueZ lists. Pure.
//! - `bluez` (Linux only): the objects on the system bus and the worker that registers them.
//!   A thin layer over the parts above; it needs `bluetoothd`.
//! - `winrt` (Windows only): the GATT service provider, its characteristics and advertisement.
//!   A thin layer as well; Windows reserves the Device Information service, so only RSC is
//!   published there, and the advertised name is the computer's.
//! - `handle` (Linux and Windows): [`FootPodPeripheral`], the handle the app and the dev tool
//!   hold; the pod runs on its own thread.
//!
//! Data out only. What a watch writes (the client configuration descriptors, handled by
//! BlueZ itself, and the SC Control Point) is answered in [`server`] and never leaves it: the
//! caller gets states and notes ([`Signal`]), nothing else. This module knows nothing of the
//! treadmill; a source-scan test keeps it that way.

pub mod adapter;
pub mod errors;
pub mod server;
pub mod table;

#[cfg(target_os = "linux")]
mod bluez;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod handle;
#[cfg(target_os = "windows")]
mod winrt;

#[cfg(test)]
mod tests;

use std::sync::Arc;

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use handle::FootPodPeripheral;

/// What the peripheral reports: the same states as the Android server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeripheralState {
    /// Not running.
    Off,
    /// Advertising: a watch can find the computer.
    Advertising,
    /// A watch made a request and has not subscribed yet.
    Connected,
    /// A watch subscribed to the measurement: measurements are notified.
    Subscribed,
    /// The pod cannot run here now, and why, in plain words (no adapter, Bluetooth off,
    /// `bluetoothd` not running, advertising not supported or refused).
    Unavailable(String),
    /// The pod failed, and why, in plain words.
    Failed(String),
}

/// One report of the peripheral.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    /// A state it reached.
    State(PeripheralState),
    /// A diagnostics note for the session log, in plain words. Never a device's name or
    /// address: a device is a tag ("device 1") given per start.
    Note(String),
}

/// Called with every signal, on the peripheral's own thread.
pub type Report = Arc<dyn Fn(Signal) + Send + Sync>;

/// What the peripheral offers besides the fixed table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Device Information, Software Revision String: the version of the program.
    pub software_revision: String,
}
