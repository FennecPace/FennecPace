//! [`BleTransport`]: `fennecpace_ftms::transport::Transport` over a connected btleplug peripheral.
//!
//! Disconnect detection, so that `TransportError::Disconnected` arrives promptly (the safety rule
//! "no target writes after a reconnect until the user confirms" starts from it): the adapter's `DeviceDisconnected` event for this peripheral, the end of the
//! notification stream, a once-per-second `is_connected` check while waiting for a notification,
//! and an `is_connected` check after any failed operation. Once seen, the link stays
//! disconnected.

use std::pin::Pin;
use std::time::Duration;

use btleplug::api::{CentralEvent, Characteristic, Peripheral as _, ValueNotification, WriteType};
use btleplug::platform::{Peripheral, PeripheralId};
use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use futures_util::{FutureExt as _, Stream, StreamExt as _, stream};

use crate::error::BleError;

type Events = Pin<Box<dyn Stream<Item = CentralEvent> + Send>>;
type Notifications = Pin<Box<dyn Stream<Item = ValueNotification> + Send>>;

/// How often [`Transport::next_notification`] asks the platform whether the link is still up.
const LINK_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Longest wait for one GATT operation. The FTMS session has its own, shorter timeouts; this
/// only keeps a stuck backend call from blocking a link forever.
pub const OPERATION_TIMEOUT: Duration = Duration::from_secs(15);

/// `future`, or `TransportError::Backend("operation timed out")` once [`OPERATION_TIMEOUT`]
/// has passed. Works over any [`Transport`], not only this one.
///
/// # Errors
///
/// The future's own error, or the timeout.
pub async fn timed<F, R>(future: F) -> Result<R, TransportError>
where
    F: Future<Output = Result<R, TransportError>>,
{
    tokio::time::timeout(OPERATION_TIMEOUT, future)
        .await
        .unwrap_or_else(|_| Err(TransportError::Backend("operation timed out".into())))
}

/// A connected GATT link over btleplug. Build one with [`crate::Adapter::connect`].
pub struct BleTransport {
    peripheral: Peripheral,
    id: PeripheralId,
    events: Events,
    notifications: Notifications,
    disconnected: bool,
}

impl std::fmt::Debug for BleTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BleTransport")
            .field("id", &self.id)
            .field("disconnected", &self.disconnected)
            .finish_non_exhaustive()
    }
}

impl BleTransport {
    pub(crate) async fn new(peripheral: Peripheral, events: Events) -> Result<Self, BleError> {
        let notifications = peripheral
            .notifications()
            .await
            .map_err(BleError::backend("notification stream"))?;
        Ok(Self {
            id: peripheral.id(),
            peripheral,
            events,
            notifications,
            disconnected: false,
        })
    }

    /// Takes every adapter event that is already queued, without waiting, and notes a
    /// disconnect of this peripheral.
    fn drain_events(&mut self) {
        while let Some(event) = self.events.next().now_or_never() {
            match event {
                Some(CentralEvent::DeviceDisconnected(id)) if id == self.id => {
                    self.disconnected = true;
                }
                Some(_) => {}
                None => {
                    // The adapter event stream ended; rely on the other checks from here.
                    self.events = Box::pin(stream::pending());
                    break;
                }
            }
        }
    }

    fn check_link(&mut self) -> Result<(), TransportError> {
        self.drain_events();
        if self.disconnected {
            Err(TransportError::Disconnected)
        } else {
            Ok(())
        }
    }

    fn find(&self, uuid: u128) -> Result<Characteristic, TransportError> {
        self.peripheral
            .characteristics()
            .into_iter()
            .find(|c| c.uuid.as_u128() == uuid)
            .ok_or(TransportError::CharacteristicNotFound {
                characteristic: uuid,
            })
    }

    /// Maps a btleplug error, asking the platform whether the link is still up first.
    async fn map_error(&mut self, error: btleplug::Error) -> TransportError {
        if matches!(error, btleplug::Error::NotConnected)
            || matches!(self.peripheral.is_connected().await, Ok(false))
        {
            self.disconnected = true;
            return TransportError::Disconnected;
        }
        match att_error_code(&error.to_string()) {
            Some(code) => TransportError::ErrorResponse { code },
            None => TransportError::Backend(Box::new(error)),
        }
    }
}

impl Transport for BleTransport {
    async fn read(&mut self, characteristic: u128) -> Result<Vec<u8>, TransportError> {
        self.check_link()?;
        let c = self.find(characteristic)?;
        match self.peripheral.read(&c).await {
            Ok(value) => Ok(value),
            Err(error) => Err(self.map_error(error).await),
        }
    }

    async fn write(&mut self, characteristic: u128, value: &[u8]) -> Result<(), TransportError> {
        self.check_link()?;
        let c = self.find(characteristic)?;
        match self
            .peripheral
            .write(&c, value, WriteType::WithResponse)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => Err(self.map_error(error).await),
        }
    }

    async fn subscribe(&mut self, characteristic: u128) -> Result<(), TransportError> {
        self.check_link()?;
        let c = self.find(characteristic)?;
        match self.peripheral.subscribe(&c).await {
            Ok(()) => Ok(()),
            Err(error) => Err(self.map_error(error).await),
        }
    }

    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        self.check_link()?;
        loop {
            tokio::select! {
                value = self.notifications.next() => {
                    return match value {
                        Some(n) => Ok(Notification {
                            characteristic: n.uuid.as_u128(),
                            value: n.value,
                        }),
                        None => {
                            self.disconnected = true;
                            Err(TransportError::Disconnected)
                        }
                    };
                }
                event = self.events.next() => match event {
                    Some(CentralEvent::DeviceDisconnected(id)) if id == self.id => {
                        self.disconnected = true;
                        return Err(TransportError::Disconnected);
                    }
                    Some(_) => {}
                    None => self.events = Box::pin(stream::pending()),
                },
                () = tokio::time::sleep(LINK_CHECK_INTERVAL) => {
                    if matches!(self.peripheral.is_connected().await, Ok(false)) {
                        self.disconnected = true;
                        return Err(TransportError::Disconnected);
                    }
                }
            }
        }
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        if self.disconnected {
            return Ok(());
        }
        let result = self.peripheral.disconnect().await;
        self.disconnected = true;
        result.map_err(|e| TransportError::Backend(Box::new(e)))
    }
}

/// Finds an ATT error code in a platform error message.
///
/// btleplug does not carry ATT error codes as data. BlueZ puts them into the D-Bus error text as
/// `ATT error: 0x..`; this extracts that octet. Windows reports only "ProtocolError" without the
/// code, so there the error stays a backend error with its text.
// Unverified against BlueZ: the exact message format, taken as "Operation failed with ATT error:
// 0x%02x". A different format only means the error is reported as a backend error with its text.
#[must_use]
pub fn att_error_code(message: &str) -> Option<u8> {
    const MARKER: &str = "ATT error: 0x";
    let start = message.find(MARKER)?.checked_add(MARKER.len())?;
    let digits = message.get(start..)?;
    let hex: String = digits
        .chars()
        .take_while(char::is_ascii_hexdigit)
        .take(3)
        .collect();
    if hex.is_empty() || hex.len() > 2 {
        return None;
    }
    u8::from_str_radix(&hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_att_code_from_bluez_text() {
        assert_eq!(
            att_error_code("org.bluez.Error.Failed: Operation failed with ATT error: 0xfd"),
            Some(0xFD)
        );
        assert_eq!(att_error_code("ATT error: 0x00"), Some(0x00));
        assert_eq!(att_error_code("ATT error: 0xFF trailing"), Some(0xFF));
        assert_eq!(att_error_code("ATT error: 0x3"), Some(0x03));
    }

    #[test]
    fn rejects_text_without_a_valid_code() {
        assert_eq!(att_error_code(""), None);
        assert_eq!(att_error_code("ProtocolError"), None);
        assert_eq!(att_error_code("ATT error: 0x"), None);
        assert_eq!(att_error_code("ATT error: 0xzz"), None);
        // Three hex digits do not fit an octet.
        assert_eq!(att_error_code("ATT error: 0x100"), None);
    }
}
