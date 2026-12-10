//! A simulated Bluetooth heart-rate sensor (Heart Rate Service `0x180D`) on a virtual clock.
//!
//! The runner model is the one the simulated treadmill uses for its own Heart Rate field
//! ([`heart_rate_goal_milli`], [`settle_milli`]): rest at [`HR_REST`] bpm, rising with belt speed
//! and incline, with a lag of [`HR_LAG`]. The host passes the effort in on every
//! [`SimulatedHeartRateSensor::advance`], so the sensor follows whatever belt the app shows.
//!
//! Fault injection: skin contact lost ([`SimulatedHeartRateSensor::set_contact`]: the sensor
//! keeps notifying, with contact "not detected" and 0 bpm), and the sensor leaving range
//! ([`SimulatedHeartRateSensor::set_in_range`]: the link drops and connects are refused until it
//! is back).

use std::collections::VecDeque;
use std::future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};
use std::time::Duration;

use fennecpace_ftms::codec::heart_rate::HeartRateMeasurement;
use fennecpace_ftms::transport::{Notification, Transport, TransportError, error_code};
use fennecpace_ftms::uuid;

use crate::treadmill::{HR_LAG, HR_REST, QUEUE_CAPACITY};

const MEASUREMENT: u128 = uuid::expand(uuid::HEART_RATE_MEASUREMENT);
const LOCATION: u128 = uuid::expand(uuid::BODY_SENSOR_LOCATION);

/// ATT error Read Not Permitted, for a read of the notify-only measurement.
// Unverified against the Core Specification (Vol 3, Part F, ATT error codes): the value 0x02.
const READ_NOT_PERMITTED: u8 = 0x02;

/// Body Sensor Location the simulated sensor reports: chest.
const CHEST: u8 = 1;

/// Highest rate the runner model reaches, thousandths of a bpm.
const HR_MAX_MILLI: i128 = 200_000;

/// The rate the runner settles at for this effort, thousandths of a bpm: rest + 7 bpm per km/h
/// + 2.5 bpm per % incline (uphill, belt moving only), at most 200 bpm.
#[must_use]
pub(crate) fn heart_rate_goal_milli(speed_centi_kmh: u16, incline_deci_percent: i16) -> i128 {
    let speed = i128::from(speed_centi_kmh);
    let incline = if speed > 0 {
        i128::from(incline_deci_percent).max(0)
    } else {
        0
    };
    (i128::from(HR_REST) * 1000 + speed * 70 + incline * 250).min(HR_MAX_MILLI)
}

/// Moves `milli` towards `goal` over `dt` nanoseconds with the time constant [`HR_LAG`]
/// (straight to the goal once `dt` reaches it).
#[must_use]
pub(crate) fn settle_milli(milli: i128, goal: i128, dt: i128) -> i128 {
    let lag = i128::try_from(HR_LAG.as_nanos()).unwrap_or(i128::MAX);
    if dt >= lag {
        goal
    } else {
        milli + (goal - milli) * dt / lag
    }
}

/// What the runner is doing, for [`SimulatedHeartRateSensor::advance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Effort {
    /// Belt speed, 0.01 km/h.
    pub speed: u16,
    /// Incline, 0.1 %.
    pub incline: i16,
}

/// A snapshot of the simulated sensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SensorState {
    /// The runner's heart rate, whole bpm (what the sensor measures with contact).
    pub bpm: u16,
    /// Skin contact.
    pub contact: bool,
    /// In range: connects are accepted.
    pub in_range: bool,
    /// A client is connected.
    pub connected: bool,
}

#[derive(Debug)]
struct Sensor {
    now: Duration,
    milli: i128,
    contact: bool,
    in_range: bool,
    link: Option<SensorLink>,
    next_link_id: u64,
    waker: Option<Waker>,
}

#[derive(Debug)]
struct SensorLink {
    id: u64,
    subscribed: bool,
    queue: VecDeque<Notification>,
}

fn lock(sensor: &Mutex<Sensor>) -> MutexGuard<'_, Sensor> {
    // A panic while holding the lock leaves the sensor in a valid state; carry on with it.
    sensor.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A simulated heart-rate sensor. Clones share the same sensor.
///
/// Notifies one Heart Rate Measurement per whole virtual second while subscribed: `uint8`
/// value, contact supported, one RR-interval matching the rate. No randomness.
#[derive(Debug, Clone)]
pub struct SimulatedHeartRateSensor {
    sensor: Arc<Mutex<Sensor>>,
}

impl Default for SimulatedHeartRateSensor {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatedHeartRateSensor {
    /// A sensor at virtual time zero, in range, with contact, the runner at rest.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sensor: Arc::new(Mutex::new(Sensor {
                now: Duration::ZERO,
                milli: i128::from(HR_REST) * 1000,
                contact: true,
                in_range: true,
                link: None,
                next_link_id: 0,
                waker: None,
            })),
        }
    }

    /// Opens a new link, dropping an older one. `None` while the sensor is out of range.
    #[must_use]
    pub fn connect(&self) -> Option<SimHeartRateLink> {
        let mut s = lock(&self.sensor);
        if !s.in_range {
            return None;
        }
        s.end_link();
        let id = s.next_link_id;
        s.next_link_id = id.wrapping_add(1);
        s.link = Some(SensorLink {
            id,
            subscribed: false,
            queue: VecDeque::new(),
        });
        Some(SimHeartRateLink {
            sensor: Arc::clone(&self.sensor),
            id,
        })
    }

    /// Moves virtual time forward with the runner at this effort. Notifies at every whole
    /// virtual second passed; of a long span only the last [`QUEUE_CAPACITY`] seconds.
    pub fn advance(&self, span: Duration, effort: Effort) {
        lock(&self.sensor).advance(span, effort);
    }

    /// Skin contact found or lost. Without contact the sensor notifies 0 bpm, contact "not
    /// detected".
    pub fn set_contact(&self, contact: bool) {
        lock(&self.sensor).contact = contact;
    }

    /// Out of range drops the link and refuses connects until back in range.
    pub fn set_in_range(&self, in_range: bool) {
        let mut s = lock(&self.sensor);
        s.in_range = in_range;
        if !in_range {
            s.end_link();
        }
    }

    /// A snapshot.
    #[must_use]
    pub fn state(&self) -> SensorState {
        let s = lock(&self.sensor);
        SensorState {
            bpm: s.bpm(),
            contact: s.contact,
            in_range: s.in_range,
            connected: s.link.is_some(),
        }
    }
}

impl Sensor {
    fn bpm(&self) -> u16 {
        u16::try_from((self.milli + 500) / 1000).unwrap_or(u16::MAX)
    }

    fn measurement(&self) -> HeartRateMeasurement {
        if !self.contact {
            return HeartRateMeasurement {
                bpm: 0,
                contact: Some(false),
                ..HeartRateMeasurement::default()
            };
        }
        let bpm = self.bpm().max(1);
        HeartRateMeasurement {
            bpm,
            contact: Some(true),
            energy_kj: None,
            // One beat in 1/1024 s.
            rr_intervals_1024: vec![u16::try_from(60 * 1024 / u32::from(bpm)).unwrap_or(u16::MAX)],
        }
    }

    fn advance(&mut self, span: Duration, effort: Effort) {
        let goal = heart_rate_goal_milli(effort.speed, effort.incline);
        let end = self.now.saturating_add(span);
        let first = self.now.as_secs().saturating_add(1);
        let last = end.as_secs();
        let skip_to = last.saturating_sub(QUEUE_CAPACITY as u64).max(first);
        if skip_to > first {
            let at = Duration::from_secs(skip_to - 1);
            self.step_to(at, goal);
        }
        for second in skip_to..=last {
            self.step_to(Duration::from_secs(second), goal);
            self.notify();
        }
        self.step_to(end, goal);
    }

    fn step_to(&mut self, time: Duration, goal: i128) {
        let dt = i128::try_from(time.saturating_sub(self.now).as_nanos()).unwrap_or(i128::MAX);
        self.milli = settle_milli(self.milli, goal, dt);
        self.now = time.max(self.now);
    }

    fn notify(&mut self) {
        let value = self.measurement().encode();
        let Some(link) = self.link.as_mut().filter(|l| l.subscribed) else {
            return;
        };
        if link.queue.len() >= QUEUE_CAPACITY {
            link.queue.pop_front();
        }
        link.queue.push_back(Notification {
            characteristic: MEASUREMENT,
            value,
        });
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn end_link(&mut self) {
        self.link = None;
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn link(&mut self, id: u64) -> Result<&mut SensorLink, TransportError> {
        self.link
            .as_mut()
            .filter(|l| l.id == id)
            .ok_or(TransportError::Disconnected)
    }
}

/// The client end of a link to a [`SimulatedHeartRateSensor`]. Implements [`Transport`]:
/// subscribe to Heart Rate Measurement, read Body Sensor Location; nothing is writable.
#[derive(Debug)]
pub struct SimHeartRateLink {
    sensor: Arc<Mutex<Sensor>>,
    id: u64,
}

impl Transport for SimHeartRateLink {
    async fn read(&mut self, characteristic: u128) -> Result<Vec<u8>, TransportError> {
        let mut s = lock(&self.sensor);
        s.link(self.id)?;
        if characteristic == LOCATION {
            Ok(vec![CHEST])
        } else if characteristic == MEASUREMENT {
            // Notify only (HRS §3.1).
            Err(TransportError::ErrorResponse {
                code: READ_NOT_PERMITTED,
            })
        } else {
            Err(TransportError::CharacteristicNotFound { characteristic })
        }
    }

    async fn write(&mut self, characteristic: u128, _value: &[u8]) -> Result<(), TransportError> {
        let mut s = lock(&self.sensor);
        s.link(self.id)?;
        if characteristic == LOCATION || characteristic == MEASUREMENT {
            Err(TransportError::ErrorResponse {
                code: error_code::WRITE_REQUEST_REJECTED,
            })
        } else {
            Err(TransportError::CharacteristicNotFound { characteristic })
        }
    }

    async fn subscribe(&mut self, characteristic: u128) -> Result<(), TransportError> {
        let mut s = lock(&self.sensor);
        let link = s.link(self.id)?;
        if characteristic == MEASUREMENT {
            link.subscribed = true;
            Ok(())
        } else {
            Err(TransportError::CharacteristicNotFound { characteristic })
        }
    }

    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        let id = self.id;
        future::poll_fn(|cx| {
            let mut s = lock(&self.sensor);
            let link = s.link(id)?;
            if let Some(n) = link.queue.pop_front() {
                return Poll::Ready(Ok(n));
            }
            s.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        let mut s = lock(&self.sensor);
        if s.link(self.id).is_ok() {
            s.end_link();
        }
        Ok(())
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Waker};

    use super::*;

    /// Polls a future that must be ready at once.
    fn now<F: Future>(f: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        match pin!(f).poll(&mut cx) {
            Poll::Ready(v) => v,
            Poll::Pending => panic!("future not ready"),
        }
    }

    fn pending<F: Future>(f: F) -> bool {
        let mut cx = Context::from_waker(Waker::noop());
        pin!(f).poll(&mut cx).is_pending()
    }

    fn next(link: &mut SimHeartRateLink) -> HeartRateMeasurement {
        let n = now(link.next_notification()).unwrap();
        assert_eq!(n.characteristic, MEASUREMENT);
        HeartRateMeasurement::decode(&n.value).unwrap()
    }

    const RUN: Effort = Effort {
        speed: 1000,
        incline: 0,
    };

    #[test]
    fn goal_follows_effort_and_saturates() {
        assert_eq!(heart_rate_goal_milli(0, 0), 70_000);
        // Incline counts only with the belt moving, and only uphill.
        assert_eq!(heart_rate_goal_milli(0, 100), 70_000);
        assert_eq!(heart_rate_goal_milli(1000, 0), 140_000);
        assert_eq!(heart_rate_goal_milli(1000, -50), 140_000);
        assert_eq!(heart_rate_goal_milli(1000, 40), 150_000);
        assert_eq!(heart_rate_goal_milli(u16::MAX, i16::MAX), HR_MAX_MILLI);
    }

    #[test]
    fn settle_reaches_the_goal_after_the_lag() {
        let lag = i128::try_from(HR_LAG.as_nanos()).unwrap();
        assert_eq!(settle_milli(70_000, 140_000, 0), 70_000);
        assert_eq!(settle_milli(70_000, 140_000, lag), 140_000);
        assert_eq!(settle_milli(70_000, 140_000, i128::MAX), 140_000);
        let half = settle_milli(70_000, 140_000, lag / 2);
        assert!(half > 70_000 && half < 140_000);
    }

    #[test]
    fn notifies_once_per_virtual_second_after_subscribing() {
        let sensor = SimulatedHeartRateSensor::new();
        let mut link = sensor.connect().unwrap();
        sensor.advance(Duration::from_secs(1), RUN);
        assert!(
            pending(link.next_notification()),
            "nothing before subscribe"
        );
        now(link.subscribe(MEASUREMENT)).unwrap();
        sensor.advance(Duration::from_millis(900), RUN);
        assert!(pending(link.next_notification()));
        sensor.advance(Duration::from_millis(100), RUN);
        let m = next(&mut link);
        assert_eq!(m.contact, Some(true));
        assert!(m.bpm > u16::from(HR_REST));
        assert_eq!(m.rr_intervals_1024.len(), 1);
        assert!(pending(link.next_notification()));
    }

    #[test]
    fn rate_rises_with_effort_to_the_goal() {
        let sensor = SimulatedHeartRateSensor::new();
        assert_eq!(sensor.state().bpm, u16::from(HR_REST));
        sensor.advance(HR_LAG * 4, RUN);
        assert_eq!(sensor.state().bpm, 140);
        sensor.advance(HR_LAG * 4, Effort::default());
        assert_eq!(sensor.state().bpm, u16::from(HR_REST));
    }

    #[test]
    fn contact_lost_sends_zero_without_contact() {
        let sensor = SimulatedHeartRateSensor::new();
        let mut link = sensor.connect().unwrap();
        now(link.subscribe(MEASUREMENT)).unwrap();
        sensor.set_contact(false);
        sensor.advance(Duration::from_secs(1), RUN);
        let m = next(&mut link);
        assert_eq!(m.contact, Some(false));
        assert_eq!(m.usable_bpm(), None);
        sensor.set_contact(true);
        sensor.advance(Duration::from_secs(1), RUN);
        assert!(next(&mut link).usable_bpm().is_some());
    }

    #[test]
    fn out_of_range_drops_the_link_and_refuses_connects() {
        let sensor = SimulatedHeartRateSensor::new();
        let mut link = sensor.connect().unwrap();
        now(link.subscribe(MEASUREMENT)).unwrap();
        sensor.set_in_range(false);
        assert!(matches!(
            now(link.next_notification()),
            Err(TransportError::Disconnected)
        ));
        assert!(matches!(
            now(link.subscribe(MEASUREMENT)),
            Err(TransportError::Disconnected)
        ));
        assert!(sensor.connect().is_none());
        assert!(!sensor.state().connected);
        sensor.set_in_range(true);
        let mut link = sensor.connect().unwrap();
        now(link.subscribe(MEASUREMENT)).unwrap();
        sensor.advance(Duration::from_secs(1), RUN);
        assert!(next(&mut link).usable_bpm().is_some());
    }

    #[test]
    fn a_new_link_replaces_the_old_one() {
        let sensor = SimulatedHeartRateSensor::new();
        let mut old = sensor.connect().unwrap();
        let _new = sensor.connect().unwrap();
        assert!(matches!(
            now(old.read(LOCATION)),
            Err(TransportError::Disconnected)
        ));
    }

    #[test]
    fn reads_location_and_refuses_the_rest() {
        let sensor = SimulatedHeartRateSensor::new();
        let mut link = sensor.connect().unwrap();
        assert_eq!(now(link.read(LOCATION)).unwrap(), [CHEST]);
        assert!(matches!(
            now(link.read(MEASUREMENT)),
            Err(TransportError::ErrorResponse { .. })
        ));
        assert!(matches!(
            now(link.write(LOCATION, &[2])),
            Err(TransportError::ErrorResponse { .. })
        ));
        assert!(matches!(
            now(link.subscribe(LOCATION)),
            Err(TransportError::CharacteristicNotFound { .. })
        ));
        now(link.disconnect()).unwrap();
        now(link.disconnect()).unwrap();
        assert!(!sensor.state().connected);
    }

    #[test]
    fn a_long_span_keeps_only_the_last_seconds() {
        let sensor = SimulatedHeartRateSensor::new();
        let mut link = sensor.connect().unwrap();
        now(link.subscribe(MEASUREMENT)).unwrap();
        sensor.advance(Duration::from_secs(10_000), RUN);
        let mut count = 0;
        let mut cx = Context::from_waker(Waker::noop());
        while let Poll::Ready(n) = pin!(link.next_notification()).poll(&mut cx) {
            assert!(n.is_ok());
            count += 1;
        }
        assert_eq!(count, QUEUE_CAPACITY);
        // The clock saturates instead of overflowing.
        sensor.advance(Duration::MAX, RUN);
        assert_eq!(sensor.state().bpm, 140);
    }
}
