//! `--simulate`: the same inspection against `fennecpace_sim::SimulatedTreadmill`.
//!
//! The simulator has no discovery, so its GATT table and its advertisement are built here from
//! its configuration. Its clock is virtual; [`SimTransport`] moves it along with tokio time, so
//! listen durations and timeouts behave as with a real machine (and run instantly under a paused
//! tokio clock in tests).

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_ble::{Advertisement, GattCharacteristic, GattService, GattTable, Properties};
use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use fennecpace_ftms::uuid::{self, expand};
use fennecpace_sim::{SimConfig, SimLink, SimulatedTreadmill};
use tokio::time::Instant;

/// How often a waiting [`SimTransport`] moves the simulator clock.
pub const TICK: Duration = Duration::from_millis(50);

/// A simulator profile, one per probe outcome: A full control, B incline only, C data only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Profile {
    /// Outcome A.
    FullControl,
    /// Outcome B: speed refused with "Op Code not supported".
    InclineOnly,
    /// Outcome C: no control point.
    DataOnly,
}

impl Profile {
    /// Every profile.
    pub const ALL: [Self; 3] = [Self::FullControl, Self::InclineOnly, Self::DataOnly];

    /// Name used on the command line and in the report.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::FullControl => "full-control",
            Self::InclineOnly => "incline-only",
            Self::DataOnly => "data-only",
        }
    }

    /// Parses [`Profile::name`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == text)
    }

    /// The simulator configuration.
    #[must_use]
    pub const fn config(self) -> SimConfig {
        match self {
            Self::FullControl => SimConfig::full_control(),
            Self::InclineOnly => SimConfig::incline_only(),
            Self::DataOnly => SimConfig::data_only(),
        }
    }
}

fn characteristic(short: u16, properties: Properties, cccd: bool) -> GattCharacteristic {
    GattCharacteristic {
        uuid: expand(short),
        properties,
        descriptors: if cccd {
            vec![expand(0x2902)]
        } else {
            Vec::new()
        },
    }
}

/// The GATT table the simulator serves for this configuration.
#[must_use]
pub fn gatt_table(config: &SimConfig) -> GattTable {
    let mut characteristics = vec![
        characteristic(uuid::FITNESS_MACHINE_FEATURE, Properties::READ, false),
        characteristic(uuid::TREADMILL_DATA, Properties::NOTIFY, true),
        characteristic(uuid::SUPPORTED_SPEED_RANGE, Properties::READ, false),
        characteristic(uuid::SUPPORTED_INCLINATION_RANGE, Properties::READ, false),
    ];
    if config.control_point {
        characteristics.push(characteristic(
            uuid::FITNESS_MACHINE_CONTROL_POINT,
            Properties::WRITE.union(Properties::INDICATE),
            true,
        ));
    }
    characteristics.push(characteristic(
        uuid::FITNESS_MACHINE_STATUS,
        Properties::NOTIFY,
        true,
    ));
    GattTable {
        services: vec![GattService {
            uuid: expand(uuid::FITNESS_MACHINE_SERVICE),
            primary: true,
            characteristics,
        }],
    }
}

/// The scan result the simulator stands for.
#[must_use]
pub fn advertisement(profile: Profile) -> Advertisement {
    Advertisement {
        adapter_index: 0,
        id: "simulator".to_owned(),
        address: "00:00:00:00:00:00".to_owned(),
        name: Some(format!("Simulated treadmill ({})", profile.name())),
        rssi: None,
        tx_power: None,
        services: vec![expand(uuid::FITNESS_MACHINE_SERVICE)],
        manufacturer_data: Vec::new(),
        service_data: Vec::new(),
    }
}

/// A [`SimLink`] whose simulator clock follows tokio time.
#[derive(Debug)]
pub struct SimTransport {
    link: SimLink,
    sim: Arc<SimulatedTreadmill>,
    last: Instant,
}

impl SimTransport {
    /// Connects to the simulator.
    #[must_use]
    pub fn connect(sim: Arc<SimulatedTreadmill>) -> Self {
        Self {
            link: sim.connect(),
            sim,
            last: Instant::now(),
        }
    }

    fn catch_up(&mut self) {
        let now = Instant::now();
        self.sim.advance(now.saturating_duration_since(self.last));
        self.last = now;
    }
}

/// Polls a future once with a no-op waker.
fn poll_once<F: Future>(future: F) -> Option<F::Output> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

impl Transport for SimTransport {
    async fn read(&mut self, characteristic: u128) -> Result<Vec<u8>, TransportError> {
        self.catch_up();
        self.link.read(characteristic).await
    }

    async fn write(&mut self, characteristic: u128, value: &[u8]) -> Result<(), TransportError> {
        self.catch_up();
        self.link.write(characteristic, value).await
    }

    async fn subscribe(&mut self, characteristic: u128) -> Result<(), TransportError> {
        self.catch_up();
        self.link.subscribe(characteristic).await
    }

    /// Cancel-safe: a notification is taken from the simulator only when it is returned.
    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        loop {
            self.catch_up();
            if let Some(result) = poll_once(self.link.next_notification()) {
                return result;
            }
            tokio::time::sleep(TICK).await;
        }
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        self.link.disconnect().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_round_trip_by_name() {
        for p in Profile::ALL {
            assert_eq!(Profile::parse(p.name()), Some(p));
        }
        assert_eq!(Profile::parse(""), None);
        assert_eq!(Profile::parse("Full-Control"), None);
    }

    #[test]
    fn data_only_table_has_no_control_point() {
        let cp = expand(uuid::FITNESS_MACHINE_CONTROL_POINT);
        assert!(
            gatt_table(&Profile::DataOnly.config())
                .characteristic(cp)
                .is_none()
        );
        assert!(
            gatt_table(&Profile::FullControl.config())
                .characteristic(cp)
                .is_some()
        );
    }
}
