//! A scripted in-memory GATT link, for tests that need exact control over every byte.
//!
//! Readable values are preset, writes are logged, and notifications are delivered from a queue the
//! test fills. It does not behave like a treadmill; [`crate::SimulatedTreadmill`] does.

use std::collections::{BTreeMap, VecDeque};
use std::future;

use fennecpace_ftms::transport::{Notification, Transport, TransportError};

/// A scripted in-memory GATT link.
#[derive(Debug, Default)]
pub struct FakeTreadmill {
    values: BTreeMap<u128, Vec<u8>>,
    subscribed: Vec<u128>,
    writes: Vec<(u128, Vec<u8>)>,
    pending: VecDeque<Notification>,
    disconnected: bool,
}

impl FakeTreadmill {
    /// Creates a connected fake with no characteristics.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a characteristic, or replaces its value. Only characteristics added here can be read,
    /// written or subscribed to.
    pub fn set_value(&mut self, characteristic: u128, value: Vec<u8>) {
        self.values.insert(characteristic, value);
    }

    /// Queues a notification for [`Transport::next_notification`]. It is delivered only if the
    /// characteristic is subscribed at the time it is taken from the queue.
    pub fn push_notification(&mut self, notification: Notification) {
        self.pending.push_back(notification);
    }

    /// Every write received so far, oldest first.
    #[must_use]
    pub fn writes(&self) -> &[(u128, Vec<u8>)] {
        &self.writes
    }

    /// Drops the link, as if the machine went out of range.
    pub fn force_disconnect(&mut self) {
        self.disconnected = true;
    }

    fn check(&self, characteristic: u128) -> Result<(), TransportError> {
        if self.disconnected {
            Err(TransportError::Disconnected)
        } else if self.values.contains_key(&characteristic) {
            Ok(())
        } else {
            Err(TransportError::CharacteristicNotFound { characteristic })
        }
    }
}

impl Transport for FakeTreadmill {
    async fn read(&mut self, characteristic: u128) -> Result<Vec<u8>, TransportError> {
        self.check(characteristic)?;
        Ok(self
            .values
            .get(&characteristic)
            .cloned()
            .unwrap_or_default())
    }

    async fn write(&mut self, characteristic: u128, value: &[u8]) -> Result<(), TransportError> {
        self.check(characteristic)?;
        self.writes.push((characteristic, value.to_vec()));
        Ok(())
    }

    async fn subscribe(&mut self, characteristic: u128) -> Result<(), TransportError> {
        self.check(characteristic)?;
        if !self.subscribed.contains(&characteristic) {
            self.subscribed.push(characteristic);
        }
        Ok(())
    }

    /// Returns the next queued notification for a subscribed characteristic, discarding queued
    /// ones for characteristics that are not subscribed. With nothing left in the queue the future
    /// never completes, because nothing can push to the queue while it is borrowed.
    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        while let Some(notification) = self.pending.pop_front() {
            if self.disconnected {
                return Err(TransportError::Disconnected);
            }
            if self.subscribed.contains(&notification.characteristic) {
                return Ok(notification);
            }
        }
        if self.disconnected {
            return Err(TransportError::Disconnected);
        }
        future::pending().await
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        self.disconnected = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use fennecpace_ftms::uuid::{FITNESS_MACHINE_STATUS, TREADMILL_DATA, expand};

    use super::*;

    /// Polls a future once. Every fake operation except an empty `next_notification` completes on
    /// the first poll, so no executor is needed.
    fn poll_once<F: Future>(future: F) -> Poll<F::Output> {
        let mut cx = Context::from_waker(Waker::noop());
        pin!(future).poll(&mut cx)
    }

    #[test]
    fn read_returns_preset_value() {
        let mut fake = FakeTreadmill::new();
        fake.set_value(expand(TREADMILL_DATA), vec![1, 2]);
        assert!(matches!(
            poll_once(fake.read(expand(TREADMILL_DATA))),
            Poll::Ready(Ok(ref v)) if v == &[1, 2]
        ));
    }

    #[test]
    fn unknown_characteristic_is_reported() {
        let mut fake = FakeTreadmill::new();
        assert!(matches!(
            poll_once(fake.read(expand(TREADMILL_DATA))),
            Poll::Ready(Err(TransportError::CharacteristicNotFound { .. }))
        ));
    }

    #[test]
    fn writes_are_logged() {
        let mut fake = FakeTreadmill::new();
        fake.set_value(expand(TREADMILL_DATA), Vec::new());
        assert!(matches!(
            poll_once(fake.write(expand(TREADMILL_DATA), &[0x00])),
            Poll::Ready(Ok(()))
        ));
        assert_eq!(fake.writes(), &[(expand(TREADMILL_DATA), vec![0x00])]);
    }

    #[test]
    fn only_subscribed_notifications_are_delivered() {
        let mut fake = FakeTreadmill::new();
        fake.set_value(expand(TREADMILL_DATA), Vec::new());
        fake.set_value(expand(FITNESS_MACHINE_STATUS), Vec::new());
        assert!(matches!(
            poll_once(fake.subscribe(expand(TREADMILL_DATA))),
            Poll::Ready(Ok(()))
        ));
        fake.push_notification(Notification {
            characteristic: expand(FITNESS_MACHINE_STATUS),
            value: vec![9],
        });
        fake.push_notification(Notification {
            characteristic: expand(TREADMILL_DATA),
            value: vec![7],
        });
        assert!(matches!(
            poll_once(fake.next_notification()),
            Poll::Ready(Ok(Notification { characteristic, ref value }))
                if characteristic == expand(TREADMILL_DATA) && value == &[7]
        ));
        assert!(poll_once(fake.next_notification()).is_pending());
    }

    #[test]
    fn dropping_a_pending_notification_wait_loses_nothing() {
        let mut fake = FakeTreadmill::new();
        fake.set_value(expand(TREADMILL_DATA), Vec::new());
        assert!(matches!(
            poll_once(fake.subscribe(expand(TREADMILL_DATA))),
            Poll::Ready(Ok(()))
        ));
        // Pending on an empty queue, then dropped.
        assert!(poll_once(fake.next_notification()).is_pending());
        fake.push_notification(Notification {
            characteristic: expand(TREADMILL_DATA),
            value: vec![3],
        });
        assert!(matches!(
            poll_once(fake.next_notification()),
            Poll::Ready(Ok(Notification { ref value, .. })) if value == &[3]
        ));
    }

    #[test]
    fn everything_fails_after_disconnect() {
        let mut fake = FakeTreadmill::new();
        fake.set_value(expand(TREADMILL_DATA), Vec::new());
        fake.force_disconnect();
        assert!(matches!(
            poll_once(fake.read(expand(TREADMILL_DATA))),
            Poll::Ready(Err(TransportError::Disconnected))
        ));
        assert!(matches!(
            poll_once(fake.next_notification()),
            Poll::Ready(Err(TransportError::Disconnected))
        ));
    }
}
