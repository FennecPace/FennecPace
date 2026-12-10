//! The transport interface between the FTMS session and a GATT connection.
//!
//! Two implementations are planned: the btleplug transport in `fennecpace-ble` and the in-memory
//! fake treadmill in `fennecpace-sim`. The session and everything above it only see [`Transport`].
//!
//! **The shape of [`Transport`] is provisional** until both implementations and the session exist.
//! Open points:
//!
//! - Every method takes `&mut self`, so a caller cannot wait for a notification and write at the
//!   same time. The app's link task serves both from one loop instead: it races
//!   [`Transport::next_notification`] against its queue of operations and, when an operation
//!   wins, drops the notification future and performs the operation. That relies on the
//!   cancel-safety guaranteed by [`Transport::next_notification`].
//! - Writes are always with response. The control point needs that; nothing yet needs
//!   write-without-response.
//! - Discovery and connection are not part of the trait: a transport is handed over already
//!   connected. Scanning is backend-specific. Reconnecting means getting a new transport value
//!   from the backend; a disconnected one stays disconnected.
//! - Write errors that the peripheral reports as an ATT Error Response (FTMS §4.16.3 uses two of
//!   them on the control point) arrive as [`TransportError::ErrorResponse`].
//!
//! Characteristics are addressed by their full 128-bit UUID; see [`crate::uuid::expand`].

use std::error::Error;
use std::fmt;
use std::future::Future;

/// A value pushed by the peripheral: a notification or an indication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// Full 128-bit UUID of the characteristic that sent the value.
    pub characteristic: u128,
    /// The raw value, to be decoded by [`crate::codec`].
    pub value: Vec<u8>,
}

/// A connected GATT link to a fitness machine.
///
/// The methods return `Send` futures so a transport can be driven from a multi-threaded runtime.
/// Implementations may write them as plain `async fn`.
///
/// After [`TransportError::Disconnected`] has been returned once, every later call returns it too.
pub trait Transport {
    /// Reads the current value of a characteristic.
    ///
    /// # Errors
    ///
    /// [`TransportError::CharacteristicNotFound`] if the peripheral has no such characteristic,
    /// [`TransportError::Disconnected`] if the link is gone, [`TransportError::Backend`] otherwise.
    fn read(
        &mut self,
        characteristic: u128,
    ) -> impl Future<Output = Result<Vec<u8>, TransportError>> + Send;

    /// Writes a value to a characteristic and waits for the link-layer write response.
    ///
    /// The write response only says the bytes arrived. For the control point, the result of the
    /// command comes later as an indication.
    ///
    /// # Errors
    ///
    /// As for [`Transport::read`], plus [`TransportError::ErrorResponse`] when the peripheral
    /// rejects the write with an ATT error.
    fn write(
        &mut self,
        characteristic: u128,
        value: &[u8],
    ) -> impl Future<Output = Result<(), TransportError>> + Send;

    /// Enables notifications or indications on a characteristic, whichever it supports.
    ///
    /// Values then arrive through [`Transport::next_notification`].
    ///
    /// # Errors
    ///
    /// As for [`Transport::read`].
    fn subscribe(
        &mut self,
        characteristic: u128,
    ) -> impl Future<Output = Result<(), TransportError>> + Send;

    /// Waits for the next notification or indication from any subscribed characteristic.
    ///
    /// **Cancel-safe:** dropping the returned future before it completes loses no value. A
    /// notification is taken out of the transport's queue only in the poll that returns it, so
    /// the next call returns it instead. Callers rely on this to wait for notifications and
    /// operations in one `select!`.
    ///
    /// # Errors
    ///
    /// [`TransportError::Disconnected`] when the link drops while waiting or has already dropped,
    /// [`TransportError::Backend`] for other failures.
    fn next_notification(
        &mut self,
    ) -> impl Future<Output = Result<Notification, TransportError>> + Send;

    /// Closes the link. Calling it on a closed link succeeds.
    ///
    /// # Errors
    ///
    /// [`TransportError::Backend`] if the backend fails to close the link.
    fn disconnect(&mut self) -> impl Future<Output = Result<(), TransportError>> + Send;
}

/// Errors returned by a [`Transport`].
#[derive(Debug)]
#[non_exhaustive]
pub enum TransportError {
    /// The link to the peripheral is gone.
    Disconnected,
    /// The peripheral does not expose the characteristic.
    CharacteristicNotFound {
        /// Full 128-bit UUID that was asked for.
        characteristic: u128,
    },
    /// The peripheral answered the request with an ATT Error Response. Holds its error code.
    ///
    /// FTMS uses this for control point writes that start no procedure (FTMS §4.16.3): see
    /// [`error_code`] for the codes it names.
    ErrorResponse {
        /// The ATT error code.
        code: u8,
    },
    /// Any other failure reported by the BLE backend.
    Backend(Box<dyn Error + Send + Sync + 'static>),
}

/// Common profile and service ATT error codes (Supplement to the Bluetooth Core Specification v16,
/// Part B, §1.2, Table 1.1), carried by [`TransportError::ErrorResponse`].
pub mod error_code {
    /// Write Request Rejected: the write cannot be fulfilled for reasons other than permissions.
    pub const WRITE_REQUEST_REJECTED: u8 = 0xFC;
    /// Client Characteristic Configuration Descriptor Improperly Configured. FTMS §4.16.3: a
    /// control point write while indications on the control point are not enabled.
    pub const CCCD_IMPROPERLY_CONFIGURED: u8 = 0xFD;
    /// Procedure Already in Progress. FTMS §4.16.3: a control point write while the previous
    /// procedure has not been answered yet.
    pub const PROCEDURE_ALREADY_IN_PROGRESS: u8 = 0xFE;
    /// Out of Range.
    pub const OUT_OF_RANGE: u8 = 0xFF;
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => f.write_str("link to the fitness machine is disconnected"),
            Self::CharacteristicNotFound { characteristic } => {
                write!(f, "characteristic {characteristic:032x} not found")
            }
            Self::ErrorResponse { code } => write!(f, "peripheral returned ATT error 0x{code:02x}"),
            Self::Backend(_) => f.write_str("bluetooth backend error"),
        }
    }
}

impl Error for TransportError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Backend(source) => Some(source.as_ref()),
            Self::Disconnected
            | Self::CharacteristicNotFound { .. }
            | Self::ErrorResponse { .. } => None,
        }
    }
}
