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
    /// The caller cancelled the connect (or the search before it). A link that was being made
    /// has been asked to close.
    #[error("cancelled")]
    Cancelled,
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

    /// The failure in plain words for the user, starting in lower case so it reads after a
    /// title such as "Could not connect". The platform's own text is kept at the end only where
    /// no plain reason is known, so a report from a phone still says what happened.
    #[must_use]
    pub fn plain(&self) -> String {
        const NOT_FOUND: &str =
            "the device was not found; make sure it is switched on and close by, then try again";
        const NO_ANSWER: &str =
            "the device did not answer; make sure it is switched on and close by, then try again";
        const NO_ADAPTER: &str = "Bluetooth is off or there is no Bluetooth adapter";
        const PERMISSION: &str =
            "the Bluetooth permission is missing; allow Nearby devices in the app settings";
        match self {
            Self::Unavailable(_) => "the system's Bluetooth service cannot be reached".to_owned(),
            Self::NoAdapter => NO_ADAPTER.to_owned(),
            Self::DeviceNotFound(_) => NOT_FOUND.to_owned(),
            Self::TimedOut {
                what: "connect", ..
            } => NO_ANSWER.to_owned(),
            Self::TimedOut { .. } => {
                "the device connected but did not list its services in time; try again".to_owned()
            }
            Self::Cancelled => "the connect was cancelled".to_owned(),
            Self::Platform(reason) => format!("Bluetooth is not available: {reason}"),
            Self::Backend { what, source } => match source {
                btleplug::Error::PermissionDenied => PERMISSION.to_owned(),
                btleplug::Error::DeviceNotFound => NOT_FOUND.to_owned(),
                btleplug::Error::NoAdapterAvailable => NO_ADAPTER.to_owned(),
                btleplug::Error::TimedOut(_) => NO_ANSWER.to_owned(),
                btleplug::Error::NotConnected => "the device dropped the link while connecting; \
                     it may be busy with another phone or app, try again"
                    .to_owned(),
                other => format!("it did not work, try again (at {what}: {other})"),
            },
        }
    }
}

/// Whether a failed `connect` of btleplug only failed at the MTU exchange that btleplug's
/// Android side asks for after every connect. The link itself is then up and works with the
/// default ATT MTU of 23 bytes: some devices refuse the exchange, for example while another
/// central is connected to them. The texts are those of btleplug 0.13's Java `requestMtu`;
/// other platforms never report them.
#[must_use]
pub(crate) fn mtu_refused(error: &btleplug::Error) -> bool {
    match error {
        btleplug::Error::RuntimeError(message) => {
            message.starts_with("MTU negotiation failed") || message == "Unable to request MTU"
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn runtime(message: &str) -> btleplug::Error {
        btleplug::Error::RuntimeError(message.to_owned())
    }

    fn backend(source: btleplug::Error) -> BleError {
        BleError::Backend {
            what: "connect",
            source,
        }
    }

    #[test]
    fn a_refused_mtu_exchange_is_recognised() {
        assert!(mtu_refused(&runtime("MTU negotiation failed, status: 4")));
        assert!(mtu_refused(&runtime("MTU negotiation failed, status: 133")));
        assert!(mtu_refused(&runtime("Unable to request MTU")));
    }

    #[test]
    fn other_connect_failures_are_not_an_mtu_refusal() {
        assert!(!mtu_refused(&runtime("Unable to reconnect to device")));
        assert!(!mtu_refused(&runtime("")));
        // The text only counts at the start: a message that merely mentions it is something else.
        assert!(!mtu_refused(&runtime("connect: MTU negotiation failed")));
        assert!(!mtu_refused(&btleplug::Error::NotConnected));
        assert!(!mtu_refused(&btleplug::Error::TimedOut(
            Duration::from_secs(1)
        )));
    }

    #[test]
    fn plain_text_names_no_platform_error_where_a_reason_is_known() {
        let not_connected = backend(btleplug::Error::NotConnected).plain();
        assert!(not_connected.starts_with("the device dropped the link"));
        assert!(!not_connected.contains("Not connected"));
        assert!(
            backend(btleplug::Error::PermissionDenied)
                .plain()
                .contains("Nearby devices")
        );
        assert_eq!(
            BleError::DeviceNotFound("AA".into()).plain(),
            backend(btleplug::Error::DeviceNotFound).plain()
        );
    }

    #[test]
    fn plain_text_tells_a_silent_device_from_a_slow_discovery() {
        let connect = BleError::TimedOut {
            what: "connect",
            after: Duration::from_secs(15),
        };
        let discovery = BleError::TimedOut {
            what: "service discovery",
            after: Duration::from_secs(20),
        };
        assert!(connect.plain().contains("did not answer"));
        assert!(discovery.plain().contains("did not list its services"));
    }

    #[test]
    fn plain_text_keeps_an_unknown_platform_error_at_the_end() {
        let text = backend(runtime("Unable to reconnect to device")).plain();
        assert_eq!(
            text,
            "it did not work, try again (at connect: Runtime Error: Unable to reconnect to device)"
        );
    }
}
