//! [`BleTransport`]: `fennecpace_ftms::transport::Transport` over a connected btleplug peripheral.
//!
//! Disconnect detection, so that `TransportError::Disconnected` arrives promptly (the safety rule
//! "no target writes after a reconnect until the user confirms" starts from it): the adapter's `DeviceDisconnected` event for this peripheral, the end of the
//! notification stream, a once-per-second `is_connected` check while waiting for a notification,
//! and an `is_connected` check after any failed operation. Once seen, the link stays
//! disconnected.
//!
//! An adapter event alone does not end the link: the event stream belongs to the adapter, not
//! to this link, so the `DeviceDisconnected` of an earlier link to the same device can arrive
//! after a new link is up. The platform is asked, and only "still connected" keeps the link
//! (see [`event_ends_link`]). What ended the link is kept as text in [`BleTransport::link_end`].

use std::pin::Pin;
use std::time::Duration;

use btleplug::api::{
    CentralEvent, CharPropFlags, Characteristic, Peripheral as _, ValueNotification, WriteType,
};
use btleplug::platform::{Peripheral, PeripheralId};
use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use futures_util::{FutureExt as _, Stream, StreamExt as _, stream};
use tokio::time::Instant;

use crate::error::BleError;
use crate::scan::answer;
use crate::trace;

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
    watch: LinkWatch,
    link_end: Option<String>,
    stale_events: u32,
    /// This link's name in the trace.
    label: String,
    opened: std::time::Instant,
    /// Characteristics a notification was traced for (the first of each only).
    notified: Vec<u128>,
    notifications_seen: u64,
}

/// What is still to be asked of the platform about the link. Kept in the transport and not in
/// the future of one call, so that a caller that drops [`Transport::next_notification`] again
/// and again neither puts the check off nor loses a disconnect event.
#[derive(Debug)]
struct LinkWatch {
    /// A disconnect event for this device was taken from the stream and the platform has not
    /// been asked about it yet.
    disconnect_seen: bool,
    /// When to ask the platform without an event.
    next_check: Instant,
}

impl LinkWatch {
    fn new() -> Self {
        Self {
            disconnect_seen: false,
            next_check: Instant::now() + LINK_CHECK_INTERVAL,
        }
    }

    /// The link has just shown that it is up: the next check is a full interval away.
    fn alive(&mut self) {
        self.next_check = Instant::now() + LINK_CHECK_INTERVAL;
    }

    /// Completes when the next check is due.
    async fn due(&self) {
        tokio::time::sleep_until(self.next_check).await;
    }

    /// Waits for the platform's answer to "is it connected?". Only an answer settles the
    /// pending event and the due check: dropped before it, both stay for the next call.
    async fn ask<E>(&mut self, platform: impl Future<Output = Result<bool, E>>) -> Result<bool, E> {
        let connected = platform.await;
        self.disconnect_seen = false;
        self.alive();
        connected
    }
}

/// Whether a `DeviceDisconnected` event for this device ends the link, given the platform's
/// answer to "is it connected?" asked after the event. Only a clear "yes" keeps the link: the
/// event was then left over from an earlier link. No answer counts as disconnected.
const fn event_ends_link<E>(connected: &Result<bool, E>) -> bool {
    !matches!(connected, Ok(true))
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
    pub(crate) async fn new(
        peripheral: Peripheral,
        events: Events,
        label: String,
    ) -> Result<Self, BleError> {
        let notifications = match peripheral.notifications().await {
            Ok(notifications) => notifications,
            Err(error) => {
                trace::note(format!("{label}: notification stream failed: {error}"));
                return Err(BleError::backend("notification stream")(error));
            }
        };
        Ok(Self {
            id: peripheral.id(),
            peripheral,
            events,
            notifications,
            disconnected: false,
            watch: LinkWatch::new(),
            link_end: None,
            stale_events: 0,
            label,
            opened: std::time::Instant::now(),
            notified: Vec::new(),
            notifications_seen: 0,
        })
    }

    /// What ended the link, in words for a report or a log; `None` while it is up or when this
    /// side closed it.
    #[must_use]
    pub fn link_end(&self) -> Option<&str> {
        self.link_end.as_deref()
    }

    /// How many `DeviceDisconnected` events for this device arrived while the platform still
    /// reported the link as connected (events of an earlier link).
    #[must_use]
    pub const fn stale_disconnect_events(&self) -> u32 {
        self.stale_events
    }

    fn end(&mut self, why: impl Into<String>) -> TransportError {
        self.disconnected = true;
        if self.link_end.is_none() {
            let why = why.into();
            trace::note(format!(
                "{}: LINK ENDED {} ms after setup, {} notification(s) seen: {why}",
                self.label,
                self.opened.elapsed().as_millis(),
                self.notifications_seen
            ));
            self.link_end = Some(why);
        }
        TransportError::Disconnected
    }

    /// Traces the result of one GATT operation.
    fn traced<R>(
        &self,
        what: &str,
        started: std::time::Instant,
        result: &Result<R, TransportError>,
        ok: impl FnOnce(&R) -> String,
    ) {
        let outcome = match result {
            Ok(value) => format!("ok{}", ok(value)),
            Err(error) => format!("FAILED: {error}"),
        };
        trace::note(format!(
            "{}: {what}: {outcome} ({} ms)",
            self.label,
            started.elapsed().as_millis()
        ));
    }

    /// Handles a `DeviceDisconnected` event for this device: asks the platform, and ends the
    /// link unless it is still connected. The event stays pending until the platform answered.
    async fn disconnect_event(&mut self) -> Result<(), TransportError> {
        let connected = self.watch.ask(self.peripheral.is_connected()).await;
        if event_ends_link(&connected) {
            return Err(self.end(match connected {
                Ok(_) => "the adapter reported the device as disconnected".to_owned(),
                Err(e) => format!(
                    "the adapter reported the device as disconnected (asking the platform failed: {e})"
                ),
            }));
        }
        self.stale_events = self.stale_events.saturating_add(1);
        trace::note(format!(
            "{}: a disconnect event arrived but the platform says connected: ignored as an earlier link's ({} so far)",
            self.label, self.stale_events
        ));
        Ok(())
    }

    /// Takes every adapter event that is already queued, without waiting. A disconnect of this
    /// peripheral is noted as pending.
    fn drain_events(&mut self) {
        while let Some(event) = self.events.next().now_or_never() {
            match event {
                Some(CentralEvent::DeviceDisconnected(id)) if id == self.id => {
                    self.watch.disconnect_seen = true;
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

    async fn check_link(&mut self) -> Result<(), TransportError> {
        if self.disconnected {
            return Err(TransportError::Disconnected);
        }
        self.drain_events();
        if self.watch.disconnect_seen {
            self.disconnect_event().await?;
        }
        Ok(())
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

    /// The result of a platform call, its error mapped by [`Self::map_error`].
    async fn mapped<R>(&mut self, result: btleplug::Result<R>) -> Result<R, TransportError> {
        match result {
            Ok(value) => Ok(value),
            Err(error) => Err(self.map_error(error).await),
        }
    }

    /// Maps a btleplug error, asking the platform whether the link is still up first.
    async fn map_error(&mut self, error: btleplug::Error) -> TransportError {
        let connected = self.peripheral.is_connected().await;
        trace::note(format!(
            "{}: platform error: {error}; platform says connected: {}",
            self.label,
            answer(&connected)
        ));
        if matches!(error, btleplug::Error::NotConnected) || matches!(connected, Ok(false)) {
            return self.end(format!(
                "an operation failed and the link was down: {error}"
            ));
        }
        match att_error_code(&error.to_string()) {
            Some(code) => TransportError::ErrorResponse { code },
            None => TransportError::Backend(Box::new(error)),
        }
    }
}

impl Transport for BleTransport {
    async fn read(&mut self, characteristic: u128) -> Result<Vec<u8>, TransportError> {
        let started = std::time::Instant::now();
        let what = format!("read {}", trace::short(characteristic));
        let result = async {
            self.check_link().await?;
            let c = self.find(characteristic)?;
            let answer = self.peripheral.read(&c).await;
            self.mapped(answer).await
        }
        .await;
        self.traced(&what, started, &result, |v| {
            let value = if trace::names_one_device(characteristic) {
                "value left out".to_owned()
            } else {
                trace::hex(v)
            };
            format!(", {} octet(s): {value}", v.len())
        });
        result
    }

    async fn write(&mut self, characteristic: u128, value: &[u8]) -> Result<(), TransportError> {
        let started = std::time::Instant::now();
        let what = format!(
            "write {} value {}",
            trace::short(characteristic),
            trace::hex(value)
        );
        let result = async {
            self.check_link().await?;
            let c = self.find(characteristic)?;
            let kind = write_type(c.properties);
            let answer = self.peripheral.write(&c, value, kind).await;
            self.mapped(answer).await.map(|()| kind)
        }
        .await;
        self.traced(&what, started, &result, |kind| match kind {
            WriteType::WithResponse => String::new(),
            WriteType::WithoutResponse => ", without response".to_owned(),
        });
        result.map(|_| ())
    }

    async fn subscribe(&mut self, characteristic: u128) -> Result<(), TransportError> {
        let started = std::time::Instant::now();
        let what = format!("subscribe {}", trace::short(characteristic));
        let result = async {
            self.check_link().await?;
            let c = self.find(characteristic)?;
            let answer = self.peripheral.subscribe(&c).await;
            self.mapped(answer).await
        }
        .await;
        self.traced(&what, started, &result, |()| String::new());
        result
    }

    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        self.check_link().await?;
        loop {
            tokio::select! {
                value = self.notifications.next() => {
                    return match value {
                        Some(n) => {
                            self.watch.alive();
                            let characteristic = n.uuid.as_u128();
                            self.notifications_seen = self.notifications_seen.saturating_add(1);
                            if !self.notified.contains(&characteristic) {
                                self.notified.push(characteristic);
                                trace::note(format!(
                                    "{}: first notification of {}: {} octet(s): {}",
                                    self.label,
                                    trace::short(characteristic),
                                    n.value.len(),
                                    trace::hex(&n.value)
                                ));
                            }
                            Ok(Notification {
                                characteristic,
                                value: n.value,
                            })
                        }
                        None => Err(self.end("the notification stream ended")),
                    };
                }
                event = self.events.next() => match event {
                    Some(CentralEvent::DeviceDisconnected(id)) if id == self.id => {
                        self.watch.disconnect_seen = true;
                        self.disconnect_event().await?;
                    }
                    Some(_) => {}
                    None => self.events = Box::pin(stream::pending()),
                },
                () = self.watch.due() => {
                    let connected = self.watch.ask(self.peripheral.is_connected()).await;
                    if matches!(connected, Ok(false)) {
                        return Err(self.end("the platform reported the link as down"));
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
        trace::note(format!(
            "{}: closed by the app {} ms after setup, {} notification(s) seen{}",
            self.label,
            self.opened.elapsed().as_millis(),
            self.notifications_seen,
            result
                .as_ref()
                .err()
                .map(|e| format!("; the platform's disconnect failed: {e}"))
                .unwrap_or_default()
        ));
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

/// How to write to a characteristic with these properties. With a response wherever that is
/// offered, as FTMS has it for the control point; some machines offer only the other kind there.
/// One of them confirmed every write with a response and acted on none.
fn write_type(properties: CharPropFlags) -> WriteType {
    if properties.contains(CharPropFlags::WRITE_WITHOUT_RESPONSE)
        && !properties.contains(CharPropFlags::WRITE)
    {
        WriteType::WithoutResponse
    } else {
        WriteType::WithResponse
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_ask_for_a_response_unless_only_the_other_kind_is_offered() {
        let (with, without) = (CharPropFlags::WRITE, CharPropFlags::WRITE_WITHOUT_RESPONSE);
        assert_eq!(write_type(with), WriteType::WithResponse);
        assert_eq!(write_type(with | without), WriteType::WithResponse);
        assert_eq!(
            write_type(without | CharPropFlags::INDICATE),
            WriteType::WithoutResponse
        );
        // Nothing announced: as before, the platform decides.
        assert_eq!(write_type(CharPropFlags::empty()), WriteType::WithResponse);
    }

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
    fn a_disconnect_event_ends_the_link_unless_the_platform_says_connected() {
        // Left over from an earlier link: the link stays.
        assert!(!event_ends_link(&Ok::<bool, ()>(true)));
        assert!(event_ends_link(&Ok::<bool, ()>(false)));
        // No answer: taken as disconnected, never as connected.
        assert!(event_ends_link(&Err::<bool, ()>(())));
    }

    /// How often the callers below give up, as a loop with a short tick does.
    const TICK: Duration = Duration::from_millis(100);

    #[tokio::test(start_paused = true)]
    async fn the_check_comes_due_for_a_caller_that_keeps_cancelling() {
        let watch = LinkWatch::new();
        let started = Instant::now();
        let mut cancelled = 0;
        while tokio::time::timeout(TICK, watch.due()).await.is_err() {
            cancelled += 1;
            assert!(cancelled < 20, "the check never came due");
        }
        assert!(cancelled > 1);
        assert!(started.elapsed() <= LINK_CHECK_INTERVAL + TICK);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_question_stays_open_until_it_is_answered() {
        let mut watch = LinkWatch::new();
        watch.disconnect_seen = true;
        watch.due().await;
        let unanswered = watch.ask(std::future::pending::<Result<bool, ()>>());
        assert!(tokio::time::timeout(TICK, unanswered).await.is_err());
        assert!(watch.disconnect_seen, "the event is not lost");
        assert!(watch.next_check <= Instant::now(), "the check is still due");

        assert_eq!(watch.ask(async { Ok::<_, ()>(true) }).await, Ok(true));
        assert!(!watch.disconnect_seen);
        assert_eq!(watch.next_check, Instant::now() + LINK_CHECK_INTERVAL);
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
