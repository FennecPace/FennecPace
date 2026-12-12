//! The link to a separate heart-rate sensor (Heart Rate Service): a chest strap, an arm band, or
//! a watch that broadcasts heart rate. Pure state, no I/O: the driver connects and reports.
//!
//! The sensor is display and recording only. Nothing in this module names the belt controller
//! or produces a GATT operation for the treadmill; the only thing the rest of the model takes
//! from it is [`HrSensor::bpm`] (a tripwire test in `tests/heart_rate.rs` checks this file).
//!
//! The sensor link is independent of the treadmill link: its own state, its own reconnect
//! backoff, its own commands ([`Command::ConnectSensor`], [`Command::DisconnectSensor`]).
//! Nothing the treadmill link does (connect, disconnect, loss) changes the sensor's link or
//! its stored entry; only the sensor's own controls disconnect or forget it.
//!
//! - Connect: only on the user's tap, like a treadmill; a scan or the start of the app never
//!   connects a sensor, not even the stored one. The user's connect is attempt 0; if it fails
//!   the card shows "Failed" and a toast says why. A link the user connected that drops
//!   reconnects with backoff (1 s, 2 s, 4 s ... 30 s) until the user disconnects, as the
//!   treadmill's does.
//! - A measurement counts while it is fresh ([`SENSOR_STALE_AFTER`]) and the sensor reports
//!   skin contact (or does not report contact at all). 0 bpm is no reading.

use std::time::Duration;

use fennecpace_core::safety::link::ReconnectBackoff;
use fennecpace_ftms::codec::heart_rate::{BodySensorLocation, HeartRateMeasurement};

use super::types::Command;
use super::view::DeviceStatus;

/// A sensor measurement older than this is not shown (as for Treadmill Data).
pub const SENSOR_STALE_AFTER: Duration = Duration::from_secs(5);

/// UI key of the simulated sensor entry.
pub const SIM_SENSOR_KEY: &str = "simulator-hr";

/// A heart-rate sensor the user can connect.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SensorId {
    /// The simulated sensor (feature `simulated-treadmill`).
    Simulator,
    /// A Bluetooth device, by the backend's id string.
    Ble(String),
}

impl SensorId {
    /// The id the UI passes back in `connect(id)` and `disconnect(id)`, also the stored one.
    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            Self::Simulator => SIM_SENSOR_KEY,
            Self::Ble(id) => id,
        }
    }

    /// From a UI or stored key.
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        if key == SIM_SENSOR_KEY {
            Self::Simulator
        } else {
            Self::Ble(key.to_owned())
        }
    }
}

/// Where the sensor link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// No sensor wanted.
    Idle,
    /// A connect is under way. `attempt` 0 is the user's connect, above 0 a reconnect.
    Connecting { attempt: u32 },
    /// Connected and subscribed.
    Up,
    /// Dropped; the next attempt is due in `retry_in`.
    Lost { retry_in: Duration, attempt: u32 },
}

/// The last measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Measured {
    /// Usable bpm; `None` for no contact or 0 bpm.
    bpm: Option<u16>,
    /// Contact as reported (`None`: not reported).
    contact: Option<bool>,
    age: Duration,
}

/// The heart-rate sensor link. See the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HrSensor {
    wanted: Option<SensorId>,
    /// Name shown for the wanted sensor (kept when a later scan no longer lists it).
    name: String,
    link: Link,
    failed: Option<SensorId>,
    backoff: ReconnectBackoff,
    measured: Option<Measured>,
    location: Option<BodySensorLocation>,
}

impl Default for HrSensor {
    fn default() -> Self {
        Self {
            wanted: None,
            name: String::new(),
            link: Link::Idle,
            failed: None,
            backoff: ReconnectBackoff::default(),
            measured: None,
            location: None,
        }
    }
}

impl HrSensor {
    /// The sensor that is connected or being (re)connected.
    #[must_use]
    pub const fn wanted(&self) -> Option<&SensorId> {
        self.wanted.as_ref()
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// No sensor wanted: a new connect may start.
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        matches!(self.link, Link::Idle)
    }

    /// A connect or reconnect is under way, or the next attempt is waiting: the card says
    /// "Connecting" and its action cancels.
    #[must_use]
    pub const fn is_connecting(&self) -> bool {
        matches!(self.link, Link::Connecting { .. } | Link::Lost { .. })
    }

    /// The attempt under way or due next: 0 for the user's connect, above 0 a reconnect.
    #[must_use]
    pub const fn attempt(&self) -> u32 {
        match self.link {
            Link::Connecting { attempt } | Link::Lost { attempt, .. } => attempt,
            Link::Idle | Link::Up => 0,
        }
    }

    /// Connects `id` (named `name`), replacing any other sensor.
    pub fn connect(&mut self, id: SensorId, name: &str, out: &mut Vec<Command>) {
        if self.wanted.as_ref() == Some(&id) && !self.is_idle() {
            return;
        }
        if !self.is_idle() {
            out.push(Command::DisconnectSensor);
        }
        self.backoff.reset();
        self.failed = None;
        self.measured = None;
        self.location = None;
        name.clone_into(&mut self.name);
        self.wanted = Some(id.clone());
        self.link = Link::Connecting { attempt: 0 };
        out.push(Command::ConnectSensor(id));
    }

    /// Disconnects the sensor with this key. Returns whether it was the wanted one.
    pub fn disconnect(&mut self, key: &str, out: &mut Vec<Command>) -> bool {
        if self.wanted.as_ref().is_none_or(|w| w.key() != key) {
            return false;
        }
        if !self.is_idle() {
            out.push(Command::DisconnectSensor);
        }
        self.link = Link::Idle;
        self.wanted = None;
        self.failed = None;
        self.measured = None;
        self.location = None;
        true
    }

    /// The connect succeeded and the measurement is subscribed.
    pub fn up(&mut self, out: &mut Vec<Command>) {
        match self.link {
            Link::Connecting { .. } => {
                self.link = Link::Up;
                self.backoff.reset();
            }
            // Nobody asked for this link (any more): close it.
            Link::Idle | Link::Up | Link::Lost { .. } => out.push(Command::DisconnectSensor),
        }
    }

    /// The connect failed. Returns `true` for the first attempt, which the user should hear
    /// about; later attempts just wait for the next one.
    pub fn connect_failed(&mut self) -> bool {
        match self.link {
            Link::Connecting { attempt: 0 } => {
                self.link = Link::Idle;
                self.failed = self.wanted.take();
                true
            }
            Link::Connecting { attempt } => {
                self.link = Link::Lost {
                    retry_in: self.backoff.next_delay(),
                    attempt: attempt.saturating_add(1),
                };
                false
            }
            Link::Idle | Link::Up | Link::Lost { .. } => false,
        }
    }

    /// The link is gone. A connected sensor reconnects with backoff.
    pub fn down(&mut self) -> bool {
        self.measured = None;
        match self.link {
            Link::Up => {
                self.link = Link::Lost {
                    retry_in: self.backoff.next_delay(),
                    attempt: 1,
                };
                false
            }
            Link::Connecting { attempt } if attempt > 0 => {
                self.link = Link::Lost {
                    retry_in: self.backoff.next_delay(),
                    attempt: attempt.saturating_add(1),
                };
                false
            }
            Link::Connecting { .. } => self.connect_failed(),
            Link::Idle | Link::Lost { .. } => false,
        }
    }

    /// A Heart Rate Measurement notification. Undecodable values are dropped: the last good
    /// one ages out.
    pub fn measurement(&mut self, value: &[u8]) {
        if self.link != Link::Up {
            return;
        }
        if let Ok(m) = HeartRateMeasurement::decode(value) {
            self.measured = Some(Measured {
                bpm: m.usable_bpm(),
                contact: m.contact,
                age: Duration::ZERO,
            });
        }
    }

    /// The Body Sensor Location the sensor reported.
    pub fn location(&mut self, value: &[u8]) {
        self.location = BodySensorLocation::decode(value).ok();
    }

    /// Time passed: measurements age, a due reconnect starts.
    pub fn tick(&mut self, elapsed: Duration, out: &mut Vec<Command>) {
        if let Some(m) = &mut self.measured {
            m.age = m.age.saturating_add(elapsed);
        }
        if let Link::Lost { retry_in, attempt } = self.link {
            let left = retry_in.saturating_sub(elapsed);
            match (&self.wanted, left.is_zero()) {
                (Some(id), true) => {
                    self.link = Link::Connecting { attempt };
                    out.push(Command::ConnectSensor(id.clone()));
                }
                (None, _) => self.link = Link::Idle,
                (Some(_), false) => {
                    self.link = Link::Lost {
                        retry_in: left,
                        attempt,
                    };
                }
            }
        }
    }

    /// The heart rate to show: connected, fresh, with contact, above 0 bpm.
    #[must_use]
    pub fn bpm(&self) -> Option<u16> {
        if self.link != Link::Up {
            return None;
        }
        self.measured
            .filter(|m| m.age <= SENSOR_STALE_AFTER)
            .and_then(|m| m.bpm)
    }

    /// Connected, and the last fresh measurement said "no skin contact".
    #[must_use]
    pub fn contact_lost(&self) -> bool {
        self.link == Link::Up
            && self
                .measured
                .is_some_and(|m| m.age <= SENSOR_STALE_AFTER && m.contact == Some(false))
    }

    /// The card status of the sensor with this id.
    #[must_use]
    pub fn status(&self, id: &SensorId) -> DeviceStatus {
        if self.wanted.as_ref() == Some(id) {
            match self.link {
                Link::Connecting { .. } | Link::Lost { .. } => DeviceStatus::Connecting,
                Link::Up => DeviceStatus::Connected,
                Link::Idle => DeviceStatus::Available,
            }
        } else if self.failed.as_ref() == Some(id) {
            DeviceStatus::Failed
        } else {
            DeviceStatus::Available
        }
    }

    /// The source word for status lines: "chest strap", "wrist sensor", or "sensor".
    #[must_use]
    pub fn source_word(&self) -> &'static str {
        location_word(self.location)
    }

    /// One line for the Devices details: what the sensor link is doing.
    #[must_use]
    pub fn detail(&self) -> String {
        match self.link {
            Link::Idle => String::new(),
            Link::Connecting { attempt: 0 } => format!("Connecting to {}", self.name),
            Link::Connecting { .. } | Link::Lost { .. } => {
                format!("{}: link lost, reconnecting", self.name)
            }
            Link::Up if self.contact_lost() => {
                format!("{}: no skin contact", self.name)
            }
            Link::Up if self.bpm().is_some() => format!("{}: connected", self.name),
            Link::Up => format!("{}: connected, waiting for a reading", self.name),
        }
    }
}

/// "chest strap", "wrist sensor" ... for a Body Sensor Location, or "sensor".
#[must_use]
pub const fn location_word(location: Option<BodySensorLocation>) -> &'static str {
    match location {
        Some(BodySensorLocation::Chest) => "chest strap",
        Some(BodySensorLocation::Wrist) => "wrist sensor",
        Some(BodySensorLocation::Hand | BodySensorLocation::Finger) => "hand sensor",
        Some(BodySensorLocation::EarLobe) => "ear sensor",
        Some(BodySensorLocation::Foot) => "foot sensor",
        Some(BodySensorLocation::Other | BodySensorLocation::Reserved(_)) | None => "sensor",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTACT_142: [u8; 2] = [0x06, 142];
    const NO_CONTACT: [u8; 2] = [0x04, 0];

    fn up() -> (HrSensor, Vec<Command>) {
        let mut s = HrSensor::default();
        let mut out = Vec::new();
        s.connect(SensorId::Ble("hr-1".into()), "Strap", &mut out);
        s.up(&mut out);
        (s, out)
    }

    #[test]
    fn key_round_trips() {
        for id in [SensorId::Simulator, SensorId::Ble("AA:BB".into())] {
            assert_eq!(SensorId::from_key(id.key()), id);
        }
    }

    #[test]
    fn connect_then_measure() {
        let (mut s, out) = up();
        assert_eq!(out, [Command::ConnectSensor(SensorId::Ble("hr-1".into()))]);
        assert_eq!(s.bpm(), None);
        s.measurement(&CONTACT_142);
        assert_eq!(s.bpm(), Some(142));
        assert_eq!(
            s.status(&SensorId::Ble("hr-1".into())),
            DeviceStatus::Connected
        );
    }

    #[test]
    fn stale_after_five_seconds_exactly() {
        let (mut s, mut out) = up();
        s.measurement(&CONTACT_142);
        s.tick(SENSOR_STALE_AFTER, &mut out);
        assert_eq!(s.bpm(), Some(142));
        s.tick(Duration::from_millis(1), &mut out);
        assert_eq!(s.bpm(), None);
    }

    #[test]
    fn contact_lost_is_no_value() {
        let (mut s, _) = up();
        s.measurement(&CONTACT_142);
        s.measurement(&NO_CONTACT);
        assert_eq!(s.bpm(), None);
        assert!(s.contact_lost());
        assert!(s.detail().contains("no skin contact"));
    }

    #[test]
    fn garbage_keeps_the_last_value_until_it_ages_out() {
        let (mut s, mut out) = up();
        s.measurement(&CONTACT_142);
        s.measurement(&[]);
        s.measurement(&[0xE0, 1]);
        assert_eq!(s.bpm(), Some(142));
        s.tick(Duration::from_secs(6), &mut out);
        assert_eq!(s.bpm(), None);
    }

    #[test]
    fn zero_and_max_bpm() {
        let (mut s, _) = up();
        s.measurement(&[0x00, 0]);
        assert_eq!(s.bpm(), None);
        s.measurement(&[0x01, 0xFF, 0xFF]);
        assert_eq!(s.bpm(), Some(u16::MAX));
    }

    #[test]
    fn first_connect_failure_is_reported_and_marks_failed() {
        let mut s = HrSensor::default();
        let mut out = Vec::new();
        let id = SensorId::Ble("hr-1".into());
        s.connect(id.clone(), "Strap", &mut out);
        assert!(s.connect_failed());
        assert!(s.is_idle());
        assert_eq!(s.status(&id), DeviceStatus::Failed);
        assert_eq!(s.wanted(), None);
    }

    #[test]
    fn a_drop_reconnects_with_backoff() {
        let (mut s, mut out) = up();
        out.clear();
        s.measurement(&CONTACT_142);
        assert!(!s.down());
        assert_eq!(s.bpm(), None);
        let id = SensorId::Ble("hr-1".into());
        assert_eq!(s.status(&id), DeviceStatus::Connecting);
        s.tick(Duration::from_millis(999), &mut out);
        assert!(out.is_empty());
        s.tick(Duration::from_millis(1), &mut out);
        assert_eq!(out, [Command::ConnectSensor(id.clone())]);
        // The retry fails: the next one waits twice as long.
        out.clear();
        assert!(!s.connect_failed());
        s.tick(Duration::from_millis(1999), &mut out);
        assert!(out.is_empty());
        s.tick(Duration::from_millis(1), &mut out);
        assert_eq!(out, [Command::ConnectSensor(id)]);
        s.up(&mut out);
        s.measurement(&CONTACT_142);
        assert_eq!(s.bpm(), Some(142));
    }

    #[test]
    fn disconnect_closes_and_forgets() {
        let (mut s, mut out) = up();
        out.clear();
        assert!(!s.disconnect("other", &mut out));
        assert!(s.disconnect("hr-1", &mut out));
        assert_eq!(out, [Command::DisconnectSensor]);
        assert!(s.is_idle());
        // A late "up" from the old link is closed again.
        out.clear();
        s.up(&mut out);
        assert_eq!(out, [Command::DisconnectSensor]);
        // Measurements of a closed link are ignored.
        s.measurement(&CONTACT_142);
        assert_eq!(s.bpm(), None);
    }

    #[test]
    fn disconnect_while_waiting_to_retry_stops_retrying() {
        let (mut s, mut out) = up();
        s.down();
        out.clear();
        assert!(s.disconnect("hr-1", &mut out));
        s.tick(Duration::from_secs(60), &mut out);
        assert_eq!(out, [Command::DisconnectSensor]);
    }

    #[test]
    fn connecting_another_sensor_replaces_the_first() {
        let (mut s, mut out) = up();
        out.clear();
        s.connect(SensorId::Simulator, "Simulated", &mut out);
        assert_eq!(
            out,
            [
                Command::DisconnectSensor,
                Command::ConnectSensor(SensorId::Simulator)
            ]
        );
        // Connecting the same one again does nothing.
        out.clear();
        s.connect(SensorId::Simulator, "Simulated", &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn source_word_follows_the_location() {
        let (mut s, _) = up();
        assert_eq!(s.source_word(), "sensor");
        s.location(&[1]);
        assert_eq!(s.source_word(), "chest strap");
        s.location(&[2]);
        assert_eq!(s.source_word(), "wrist sensor");
        s.location(&[]);
        assert_eq!(s.source_word(), "sensor");
    }
}
