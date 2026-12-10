//! Fitness Machine Feature characteristic (`0x2ACC`, read).
//!
//! The value is two little-endian 32-bit bit fields: *Fitness Machine Features* then *Target
//! Setting Features* (FTMS §4.3, Table 4.2). A set bit means the server supports the feature.
//! The capability card on the Connect screen is built from this.
//!
//! Bits that FTMS 1.0 reserves (17 to 31 in both fields) are kept as received; the specification
//! requires a server to send them as 0.

use super::{DecodeError, Reader};

/// The *Fitness Machine Features* field (FTMS §4.3.1.1, Table 4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct MachineFeatures(u32);

impl MachineFeatures {
    /// Bit 0, Average Speed Supported.
    pub const AVERAGE_SPEED: Self = Self(1 << 0);
    /// Bit 1, Cadence Supported.
    pub const CADENCE: Self = Self(1 << 1);
    /// Bit 2, Total Distance Supported.
    pub const TOTAL_DISTANCE: Self = Self(1 << 2);
    /// Bit 3, Inclination Supported.
    pub const INCLINATION: Self = Self(1 << 3);
    /// Bit 4, Elevation Gain Supported.
    pub const ELEVATION_GAIN: Self = Self(1 << 4);
    /// Bit 5, Pace Supported.
    pub const PACE: Self = Self(1 << 5);
    /// Bit 6, Step Count Supported.
    pub const STEP_COUNT: Self = Self(1 << 6);
    /// Bit 7, Resistance Level Supported.
    pub const RESISTANCE_LEVEL: Self = Self(1 << 7);
    /// Bit 8, Stride Count Supported.
    pub const STRIDE_COUNT: Self = Self(1 << 8);
    /// Bit 9, Expended Energy Supported.
    pub const EXPENDED_ENERGY: Self = Self(1 << 9);
    /// Bit 10, Heart Rate Measurement Supported.
    pub const HEART_RATE_MEASUREMENT: Self = Self(1 << 10);
    /// Bit 11, Metabolic Equivalent Supported.
    pub const METABOLIC_EQUIVALENT: Self = Self(1 << 11);
    /// Bit 12, Elapsed Time Supported.
    pub const ELAPSED_TIME: Self = Self(1 << 12);
    /// Bit 13, Remaining Time Supported.
    pub const REMAINING_TIME: Self = Self(1 << 13);
    /// Bit 14, Power Measurement Supported.
    pub const POWER_MEASUREMENT: Self = Self(1 << 14);
    /// Bit 15, Force on Belt and Power Output Supported.
    pub const FORCE_ON_BELT_AND_POWER_OUTPUT: Self = Self(1 << 15);
    /// Bit 16, User Data Retention Supported.
    pub const USER_DATA_RETENTION: Self = Self(1 << 16);

    /// Wraps a raw field value, reserved bits included.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// The raw field value.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether every bit of `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The bits set in either.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// The *Target Setting Features* field (FTMS §4.3.1.2, Table 4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TargetSettingFeatures(u32);

impl TargetSettingFeatures {
    /// Bit 0, Speed Target Setting Supported.
    pub const SPEED: Self = Self(1 << 0);
    /// Bit 1, Inclination Target Setting Supported.
    pub const INCLINATION: Self = Self(1 << 1);
    /// Bit 2, Resistance Target Setting Supported.
    pub const RESISTANCE: Self = Self(1 << 2);
    /// Bit 3, Power Target Setting Supported.
    pub const POWER: Self = Self(1 << 3);
    /// Bit 4, Heart Rate Target Setting Supported.
    pub const HEART_RATE: Self = Self(1 << 4);
    /// Bit 5, Targeted Expended Energy Configuration Supported.
    pub const TARGETED_EXPENDED_ENERGY: Self = Self(1 << 5);
    /// Bit 6, Targeted Step Number Configuration Supported.
    pub const TARGETED_STEP_NUMBER: Self = Self(1 << 6);
    /// Bit 7, Targeted Stride Number Configuration Supported.
    pub const TARGETED_STRIDE_NUMBER: Self = Self(1 << 7);
    /// Bit 8, Targeted Distance Configuration Supported.
    pub const TARGETED_DISTANCE: Self = Self(1 << 8);
    /// Bit 9, Targeted Training Time Configuration Supported.
    pub const TARGETED_TRAINING_TIME: Self = Self(1 << 9);
    /// Bit 10, Targeted Time in Two Heart Rate Zones Configuration Supported.
    pub const TARGETED_TIME_IN_TWO_HR_ZONES: Self = Self(1 << 10);
    /// Bit 11, Targeted Time in Three Heart Rate Zones Configuration Supported.
    pub const TARGETED_TIME_IN_THREE_HR_ZONES: Self = Self(1 << 11);
    /// Bit 12, Targeted Time in Five Heart Rate Zones Configuration Supported.
    pub const TARGETED_TIME_IN_FIVE_HR_ZONES: Self = Self(1 << 12);
    /// Bit 13, Indoor Bike Simulation Parameters Supported.
    pub const INDOOR_BIKE_SIMULATION: Self = Self(1 << 13);
    /// Bit 14, Wheel Circumference Configuration Supported.
    pub const WHEEL_CIRCUMFERENCE: Self = Self(1 << 14);
    /// Bit 15, Spin Down Control Supported.
    pub const SPIN_DOWN_CONTROL: Self = Self(1 << 15);
    /// Bit 16, Targeted Cadence Configuration Supported.
    pub const TARGETED_CADENCE: Self = Self(1 << 16);

    /// Wraps a raw field value, reserved bits included.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// The raw field value.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether every bit of `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The bits set in either.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// The decoded Fitness Machine Feature value (FTMS §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FitnessMachineFeature {
    /// What the machine measures and reports.
    pub machine: MachineFeatures,
    /// Which targets the machine accepts through the control point.
    pub target_setting: TargetSettingFeatures,
}

impl FitnessMachineFeature {
    /// Size of the value in octets.
    pub const LEN: usize = 8;

    /// Decodes the 8-octet characteristic value.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] below 8 octets, [`DecodeError::TrailingBytes`] above.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let machine = MachineFeatures(reader.u32()?);
        let target_setting = TargetSettingFeatures(reader.u32()?);
        reader.finish()?;
        Ok(Self {
            machine,
            target_setting,
        })
    }

    /// Encodes the characteristic value.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::LEN] {
        let [a, b, c, d] = self.machine.0.to_le_bytes();
        let [e, f, g, h] = self.target_setting.0.to_le_bytes();
        [a, b, c, d, e, f, g, h]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_hand_built_value() {
        // Machine: total distance (bit 2), inclination (bit 3), elapsed time (bit 12) = 0x100C.
        // Target setting: speed (bit 0), inclination (bit 1) = 0x03.
        let bytes = [0x0C, 0x10, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00];
        let feature = FitnessMachineFeature::decode(&bytes);
        assert_eq!(
            feature,
            Ok(FitnessMachineFeature {
                machine: MachineFeatures::TOTAL_DISTANCE
                    .union(MachineFeatures::INCLINATION)
                    .union(MachineFeatures::ELAPSED_TIME),
                target_setting: TargetSettingFeatures::SPEED
                    .union(TargetSettingFeatures::INCLINATION),
            })
        );
    }

    #[test]
    fn bit_positions_match_tables_4_3_and_4_4() {
        assert_eq!(MachineFeatures::AVERAGE_SPEED.bits(), 0x0000_0001);
        assert_eq!(MachineFeatures::USER_DATA_RETENTION.bits(), 0x0001_0000);
        assert_eq!(TargetSettingFeatures::SPEED.bits(), 0x0000_0001);
        assert_eq!(
            TargetSettingFeatures::INDOOR_BIKE_SIMULATION.bits(),
            0x0000_2000
        );
        assert_eq!(TargetSettingFeatures::TARGETED_CADENCE.bits(), 0x0001_0000);
    }

    #[test]
    fn keeps_all_bits_at_u32_max() {
        let bytes = [0xFF; 8];
        let feature = FitnessMachineFeature::decode(&bytes);
        assert_eq!(feature.map(|f| f.machine.bits()), Ok(u32::MAX));
        assert_eq!(feature.map(|f| f.encode()), Ok(bytes));
    }

    #[test]
    fn round_trips() {
        let feature = FitnessMachineFeature {
            machine: MachineFeatures::from_bits(0x0001_F00F),
            target_setting: TargetSettingFeatures::from_bits(0x0000_0003),
        };
        assert_eq!(
            FitnessMachineFeature::decode(&feature.encode()),
            Ok(feature)
        );
    }

    #[test]
    fn rejects_wrong_lengths() {
        assert_eq!(
            FitnessMachineFeature::decode(&[]),
            Err(DecodeError::Truncated {
                expected: 4,
                actual: 0
            })
        );
        assert_eq!(
            FitnessMachineFeature::decode(&[0x01]),
            Err(DecodeError::Truncated {
                expected: 4,
                actual: 1
            })
        );
        assert_eq!(
            FitnessMachineFeature::decode(&[0; 7]),
            Err(DecodeError::Truncated {
                expected: 8,
                actual: 7
            })
        );
        assert_eq!(
            FitnessMachineFeature::decode(&[0; 9]),
            Err(DecodeError::TrailingBytes {
                expected: 8,
                actual: 9
            })
        );
    }
}
