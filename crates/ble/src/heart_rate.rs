//! Heart-rate sensors (Heart Rate Service `0x180D`) next to the treadmill: what a scan result is,
//! and the GATT setup of a sensor link.
//!
//! A sensor is a second peripheral, connected with [`crate::Adapter::connect`] like the
//! treadmill. Each connection owns its own [`crate::BleTransport`] (its own notification and
//! adapter event streams), so the two links share nothing but the adapter: work on one never
//! waits for the other. Reconnecting after a drop is the caller's job, as for the treadmill.
//!
//! [`set_up`] works over any [`Transport`], so the simulated sensor uses it too.

use fennecpace_ftms::transport::{Transport, TransportError};
use fennecpace_ftms::uuid;

use crate::scan::Advertisement;
use crate::transport::timed;

/// Full UUID of the Heart Rate Measurement characteristic (notify).
pub const MEASUREMENT: u128 = uuid::expand(uuid::HEART_RATE_MEASUREMENT);
/// Full UUID of the Body Sensor Location characteristic (read, optional).
pub const BODY_SENSOR_LOCATION: u128 = uuid::expand(uuid::BODY_SENSOR_LOCATION);

/// What an advertising device is, for the device list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// Advertises the Fitness Machine Service. A treadmill that also advertises Heart Rate
    /// (its own hand grips or strap receiver) is a treadmill.
    FitnessMachine,
    /// Advertises the Heart Rate Service and not the Fitness Machine Service: a chest strap,
    /// an arm band, or a watch that broadcasts heart rate.
    HeartRateSensor,
}

impl DeviceKind {
    /// The kind from the advertised service UUIDs (full 128-bit values); `None` for anything
    /// else.
    #[must_use]
    pub fn from_services(services: &[u128]) -> Option<Self> {
        if services.contains(&uuid::expand(uuid::FITNESS_MACHINE_SERVICE)) {
            Some(Self::FitnessMachine)
        } else if services.contains(&uuid::expand(uuid::HEART_RATE_SERVICE)) {
            Some(Self::HeartRateSensor)
        } else {
            None
        }
    }
}

impl Advertisement {
    /// What the device is, from its advertised services. See [`DeviceKind::from_services`].
    ///
    /// Some watches only advertise Heart Rate while their heart-rate broadcast is switched on.
    #[must_use]
    pub fn kind(&self) -> Option<DeviceKind> {
        DeviceKind::from_services(&self.services)
    }
}

/// Sets up a connected sensor: subscribes to Heart Rate Measurement, then reads Body Sensor
/// Location. Returns the location's raw value, `None` when the sensor has none or the read
/// fails (it is optional, HRS §3.2). Each step is bounded by [`crate::OPERATION_TIMEOUT`].
///
/// # Errors
///
/// The subscribe's error: the sensor is then of no use, and the caller drops the link.
pub async fn set_up<T: Transport>(transport: &mut T) -> Result<Option<Vec<u8>>, TransportError> {
    timed(transport.subscribe(MEASUREMENT)).await?;
    Ok(timed(transport.read(BODY_SENSOR_LOCATION)).await.ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FTMS: u128 = uuid::expand(uuid::FITNESS_MACHINE_SERVICE);
    const HRS: u128 = uuid::expand(uuid::HEART_RATE_SERVICE);
    const OTHER: u128 = uuid::expand(uuid::DEVICE_INFORMATION_SERVICE);

    #[test]
    fn heart_rate_only_is_a_sensor() {
        assert_eq!(
            DeviceKind::from_services(&[OTHER, HRS]),
            Some(DeviceKind::HeartRateSensor)
        );
    }

    #[test]
    fn fitness_machine_wins_over_heart_rate() {
        assert_eq!(
            DeviceKind::from_services(&[HRS, FTMS]),
            Some(DeviceKind::FitnessMachine)
        );
        assert_eq!(
            DeviceKind::from_services(&[FTMS]),
            Some(DeviceKind::FitnessMachine)
        );
    }

    #[test]
    fn nothing_known_is_no_kind() {
        assert_eq!(DeviceKind::from_services(&[]), None);
        assert_eq!(DeviceKind::from_services(&[OTHER]), None);
        // The 16-bit value alone is not the service.
        assert_eq!(DeviceKind::from_services(&[0x180D]), None);
    }

    #[test]
    fn advertisement_kind_uses_its_services() {
        let ad = Advertisement {
            adapter_index: 0,
            id: "id".into(),
            address: "00:00:00:00:00:00".into(),
            name: None,
            rssi: None,
            tx_power: None,
            services: vec![HRS],
            manufacturer_data: Vec::new(),
            service_data: Vec::new(),
        };
        assert_eq!(ad.kind(), Some(DeviceKind::HeartRateSensor));
    }
}
