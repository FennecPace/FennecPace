//! Bluetooth assigned numbers for the services and characteristics FennecPace uses.
//!
//! The constants are 16-bit assigned numbers. [`expand`] places one onto the Bluetooth base UUID
//! `0000xxxx-0000-1000-8000-00805f9b34fb` to get the full 128-bit value that GATT APIs expect.
//!
//! Source of the 16-bit values: Bluetooth SIG *Assigned Numbers* (version date 2026-12-02),
//! §3.4.2 "Services by UUID" and §3.8.2 "Characteristics by UUID".

/// The Bluetooth base UUID `00000000-0000-1000-8000-00805f9b34fb` as a 128-bit integer.
///
/// Defined in the Core Specification, Vol 3, Part B, §2.5.1, which was not obtained.
// Unverified against the Core Specification: the base UUID value.
pub const BASE_UUID: u128 = 0x0000_0000_0000_1000_8000_0080_5f9b_34fb;

/// Expands a 16-bit assigned number onto the Bluetooth base UUID.
///
/// The 16-bit value occupies bits 96 to 111, so `0x1826` becomes
/// `00001826-0000-1000-8000-00805f9b34fb`.
#[must_use]
pub const fn expand(short: u16) -> u128 {
    // Widening cast; `u128::from` is not usable in a `const fn`.
    BASE_UUID | ((short as u128) << 96)
}

/// Fitness Machine Service. Used as the scan filter and for discovery.
pub const FITNESS_MACHINE_SERVICE: u16 = 0x1826;

/// Fitness Machine Feature characteristic (read): machine features and target setting features.
pub const FITNESS_MACHINE_FEATURE: u16 = 0x2ACC;

/// Treadmill Data characteristic (notify): live speed, distance, incline and more.
pub const TREADMILL_DATA: u16 = 0x2ACD;

/// Training Status characteristic (read, notify). Optional on the machine.
pub const TRAINING_STATUS: u16 = 0x2AD3;

/// Supported Speed Range characteristic (read): minimum, maximum and increment.
pub const SUPPORTED_SPEED_RANGE: u16 = 0x2AD4;

/// Supported Inclination Range characteristic (read): minimum, maximum and increment.
pub const SUPPORTED_INCLINATION_RANGE: u16 = 0x2AD5;

/// Fitness Machine Control Point characteristic (write, indicate): commands and their responses.
pub const FITNESS_MACHINE_CONTROL_POINT: u16 = 0x2AD9;

/// Fitness Machine Status characteristic (notify): changes made on the machine side.
pub const FITNESS_MACHINE_STATUS: u16 = 0x2ADA;

/// Running Speed and Cadence service. Fallback speed source.
pub const RUNNING_SPEED_AND_CADENCE_SERVICE: u16 = 0x1814;

/// RSC Measurement characteristic (notify).
pub const RSC_MEASUREMENT: u16 = 0x2A53;

/// Heart Rate service, for an optional heart-rate sensor (strap, arm band, watch).
pub const HEART_RATE_SERVICE: u16 = 0x180D;

/// Heart Rate Measurement characteristic (notify).
pub const HEART_RATE_MEASUREMENT: u16 = 0x2A37;

/// Body Sensor Location characteristic (read, optional on the sensor).
pub const BODY_SENSOR_LOCATION: u16 = 0x2A38;

/// Device Information service (read): manufacturer, model, firmware.
pub const DEVICE_INFORMATION_SERVICE: u16 = 0x180A;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_places_short_value_on_base_uuid() {
        assert_eq!(
            expand(FITNESS_MACHINE_SERVICE),
            0x0000_1826_0000_1000_8000_0080_5f9b_34fb
        );
        assert_eq!(expand(0), BASE_UUID);
        assert_eq!(expand(u16::MAX), 0x0000_ffff_0000_1000_8000_0080_5f9b_34fb);
    }
}
