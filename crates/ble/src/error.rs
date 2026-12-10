//! Errors of the scanning and connecting API. Errors after connecting are
//! `fennecpace_ftms::transport::TransportError`.

use std::time::Duration;

/// A failure while finding adapters, scanning or connecting.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BleError {
    /// The platform Bluetooth service could not be reached (on Linux: BlueZ over D-Bus).
    #[error("bluetooth service unavailable: {0}")]
    Unavailable(#[source] btleplug::Error),
    /// The system has no Bluetooth adapter.
    #[error("no bluetooth adapter found")]
    NoAdapter,
    /// No device with this id or address was seen by the adapter.
    #[error("device {0} not found by the adapter")]
    DeviceNotFound(String),
    /// Connecting or service discovery did not finish in time.
    #[error("{what} timed out after {after:?}")]
    TimedOut {
        /// The step that timed out.
        what: &'static str,
        /// How long it was given.
        after: Duration,
    },
    /// Bluetooth cannot be used on this platform right now; the text says why (Android: not
    /// started, or the permission is missing).
    #[error("{0}")]
    Platform(String),
    /// Any other btleplug failure, with the step it happened in.
    #[error("{what} failed: {source}")]
    Backend {
        /// The step that failed.
        what: &'static str,
        /// The btleplug error.
        #[source]
        source: btleplug::Error,
    },
}

impl BleError {
    pub(crate) fn backend(what: &'static str) -> impl FnOnce(btleplug::Error) -> Self {
        move |source| Self::Backend { what, source }
    }
}
