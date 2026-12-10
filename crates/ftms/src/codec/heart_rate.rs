//! Heart Rate Service (`0x180D`) payloads: Heart Rate Measurement (`0x2A37`, notify) and Body
//! Sensor Location (`0x2A38`, read).
//!
//! Not FTMS: a separate service that chest straps, arm bands and watches that broadcast heart
//! rate expose. It lives here because it shares the decoding rules of this module (never panic,
//! little endian, strict lengths).
//!
//! Heart Rate Measurement layout (Heart Rate Service 1.0, §3.1.1): a `uint8` flags field, then
//!
//! | Flag bit | Meaning |
//! |---|---|
//! | 0 | Heart Rate Value format: 0 = `uint8`, 1 = `uint16` (bpm) |
//! | 1 | Sensor Contact Status: 1 = contact detected (only meaningful with bit 2) |
//! | 2 | Sensor Contact Support: 1 = the sensor reports contact |
//! | 3 | Energy Expended present (`uint16`, kJ since the last reset) |
//! | 4 | RR-Interval present: one or more `uint16` values to the end of the payload |
//! | 5 to 7 | reserved |
//!
//! Fields follow in that order: Heart Rate Value, Energy Expended, RR-Intervals.
//!
//! Per HRS §3.1.1.3, Energy Expended stays at `0xFFFF` once it reaches the maximum until the
//! client resets it; the codec passes it through unchanged.

use super::{DecodeError, Reader};

const VALUE_UINT16: u8 = 1 << 0;
const CONTACT_DETECTED: u8 = 1 << 1;
const CONTACT_SUPPORTED: u8 = 1 << 2;
const ENERGY_EXPENDED: u8 = 1 << 3;
const RR_INTERVALS: u8 = 1 << 4;
const RESERVED: u8 = 0xE0;

/// One Heart Rate Measurement notification.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct HeartRateMeasurement {
    /// Heart rate in beats per minute. Sent as `uint8` up to 255, else as `uint16`.
    pub bpm: u16,
    /// Skin contact: `None` when the sensor does not report it, else whether it is detected.
    pub contact: Option<bool>,
    /// Energy expended since the last reset, kJ.
    pub energy_kj: Option<u16>,
    /// RR-intervals, oldest first, in 1/1024 s.
    // Unverified against Heart Rate Service 1.0 spec: the 1/1024 s resolution comes from the GATT
    // Specification Supplement, which was not obtained; HRS 1.0 §3.1.1.4 does not state it.
    pub rr_intervals_1024: Vec<u16>,
}

impl HeartRateMeasurement {
    /// Decodes one notification.
    ///
    /// The value format follows the flag, so a sensor may send `uint16` for any value; the
    /// encoder uses `uint8` up to 255 as HRS §3.1.1.2 prefers.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] if the payload is empty or a field the flags announce is cut
    /// short (also: the RR flag set but no interval follows), [`DecodeError::TrailingBytes`] if
    /// octets follow the last announced field (an odd octet after the RR-intervals counts as
    /// trailing), [`DecodeError::ReservedFlags`] if bits 5 to 7 are set.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let flags = r.u8()?;
        if flags & RESERVED != 0 {
            return Err(DecodeError::ReservedFlags {
                flags: u16::from(flags),
            });
        }
        let has = |bit: u8| flags & bit != 0;
        let bpm = if has(VALUE_UINT16) {
            r.u16()?
        } else {
            u16::from(r.u8()?)
        };
        let contact = has(CONTACT_SUPPORTED).then(|| has(CONTACT_DETECTED));
        let energy_kj = if has(ENERGY_EXPENDED) {
            Some(r.u16()?)
        } else {
            None
        };
        let mut rr_intervals_1024 = Vec::new();
        if has(RR_INTERVALS) {
            // At least one interval; then as many whole ones as follow.
            rr_intervals_1024.push(r.u16()?);
            while r.remaining() >= 2 {
                rr_intervals_1024.push(r.u16()?);
            }
        }
        r.finish()?;
        Ok(Self {
            bpm,
            contact,
            energy_kj,
            rr_intervals_1024,
        })
    }

    /// Encodes as a sensor would: `uint8` up to 255 bpm, `uint16` above; the RR flag only with
    /// at least one interval.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut flags = 0;
        let mut body = Vec::with_capacity(5 + 2 * self.rr_intervals_1024.len());
        match u8::try_from(self.bpm) {
            Ok(small) => body.push(small),
            Err(_) => {
                flags |= VALUE_UINT16;
                body.extend_from_slice(&self.bpm.to_le_bytes());
            }
        }
        match self.contact {
            None => {}
            Some(true) => flags |= CONTACT_SUPPORTED | CONTACT_DETECTED,
            Some(false) => flags |= CONTACT_SUPPORTED,
        }
        if let Some(kj) = self.energy_kj {
            flags |= ENERGY_EXPENDED;
            body.extend_from_slice(&kj.to_le_bytes());
        }
        if !self.rr_intervals_1024.is_empty() {
            flags |= RR_INTERVALS;
            for rr in &self.rr_intervals_1024 {
                body.extend_from_slice(&rr.to_le_bytes());
            }
        }
        let mut out = Vec::with_capacity(1 + body.len());
        out.push(flags);
        out.extend_from_slice(&body);
        out
    }

    /// The heart rate to show: `None` when the sensor reports no skin contact, or for 0 bpm
    /// (no reading). A sensor that does not report contact is believed.
    #[must_use]
    pub fn usable_bpm(&self) -> Option<u16> {
        (self.contact != Some(false) && self.bpm > 0).then_some(self.bpm)
    }
}

/// Body Sensor Location (`0x2A38`, read): where the sensor is worn.
// Unverified against Heart Rate Service 1.0 spec: the values come from the GATT Specification
// Supplement, which was not obtained; HRS 1.0 §3.2 only refers to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BodySensorLocation {
    /// 0: other.
    Other,
    /// 1: chest.
    Chest,
    /// 2: wrist.
    Wrist,
    /// 3: finger.
    Finger,
    /// 4: hand.
    Hand,
    /// 5: ear lobe.
    EarLobe,
    /// 6: foot.
    Foot,
    /// A value the specification reserves, kept as sent.
    Reserved(u8),
}

impl BodySensorLocation {
    /// Decodes the one-octet value.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when empty, [`DecodeError::TrailingBytes`] above one octet.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let value = r.u8()?;
        r.finish()?;
        Ok(match value {
            0 => Self::Other,
            1 => Self::Chest,
            2 => Self::Wrist,
            3 => Self::Finger,
            4 => Self::Hand,
            5 => Self::EarLobe,
            6 => Self::Foot,
            other => Self::Reserved(other),
        })
    }

    /// Plain word for the device details ("chest").
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Chest => "chest",
            Self::Wrist => "wrist",
            Self::Finger => "finger",
            Self::Hand => "hand",
            Self::EarLobe => "ear lobe",
            Self::Foot => "foot",
            Self::Other | Self::Reserved(_) => "other",
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Result<HeartRateMeasurement, DecodeError> {
        HeartRateMeasurement::decode(bytes)
    }

    fn bpm_only(bpm: u16) -> HeartRateMeasurement {
        HeartRateMeasurement {
            bpm,
            ..HeartRateMeasurement::default()
        }
    }

    #[test]
    fn decodes_uint8_value() {
        assert_eq!(decode(&[0x00, 72]), Ok(bpm_only(72)));
    }

    #[test]
    fn decodes_uint16_value() {
        assert_eq!(decode(&[0x01, 0x2C, 0x01]), Ok(bpm_only(300)));
        // A sensor may use uint16 for a small value too.
        assert_eq!(decode(&[0x01, 72, 0x00]), Ok(bpm_only(72)));
    }

    #[test]
    fn bpm_limits() {
        assert_eq!(decode(&[0x00, 0]).map(|m| m.bpm), Ok(0));
        assert_eq!(decode(&[0x00, 255]).map(|m| m.bpm), Ok(255));
        assert_eq!(decode(&[0x01, 0xFF, 0xFF]).map(|m| m.bpm), Ok(u16::MAX));
    }

    #[test]
    fn contact_supported_and_detected() {
        let m = decode(&[0x06, 140]).unwrap();
        assert_eq!(m.contact, Some(true));
        assert_eq!(m.usable_bpm(), Some(140));
    }

    #[test]
    fn contact_supported_not_detected_gives_no_usable_value() {
        let m = decode(&[0x04, 140]).unwrap();
        assert_eq!(m.contact, Some(false));
        assert_eq!(m.usable_bpm(), None);
    }

    #[test]
    fn contact_not_supported_ignores_the_status_bit() {
        for flags in [0x00, 0x02] {
            let m = decode(&[flags, 140]).unwrap();
            assert_eq!(m.contact, None, "flags {flags:#04x}");
            assert_eq!(m.usable_bpm(), Some(140));
        }
    }

    #[test]
    fn zero_bpm_is_no_usable_value() {
        assert_eq!(decode(&[0x06, 0]).unwrap().usable_bpm(), None);
    }

    #[test]
    fn decodes_energy_expended_and_passes_max_through() {
        let m = decode(&[0x08, 120, 0x34, 0x12]).unwrap();
        assert_eq!(m.energy_kj, Some(0x1234));
        let m = decode(&[0x08, 120, 0xFF, 0xFF]).unwrap();
        assert_eq!(m.energy_kj, Some(u16::MAX));
    }

    #[test]
    fn decodes_several_rr_intervals_after_energy() {
        let m = decode(&[
            0x19, 0x96, 0x00, 0x10, 0x00, 0x00, 0x04, 0x10, 0x04, 0xFF, 0xFF,
        ])
        .unwrap();
        assert_eq!(m.bpm, 150);
        assert_eq!(m.energy_kj, Some(16));
        assert_eq!(m.rr_intervals_1024, [1024, 1040, u16::MAX]);
    }

    #[test]
    fn decodes_nine_rr_intervals_the_most_a_default_mtu_holds() {
        let mut bytes = vec![0x10, 60];
        for i in 0..9u16 {
            bytes.extend_from_slice(&(1000 + i).to_le_bytes());
        }
        let m = decode(&bytes).unwrap();
        assert_eq!(m.rr_intervals_1024, (1000..1009).collect::<Vec<u16>>());
    }

    #[test]
    fn rejects_empty_input() {
        assert_eq!(
            decode(&[]),
            Err(DecodeError::Truncated {
                expected: 1,
                actual: 0
            })
        );
    }

    #[test]
    fn rejects_every_truncation() {
        let full = HeartRateMeasurement {
            bpm: 300,
            contact: Some(true),
            energy_kj: Some(500),
            rr_intervals_1024: vec![800],
        }
        .encode();
        assert_eq!(full.len(), 7);
        for len in 0..full.len() {
            assert!(
                matches!(decode(&full[..len]), Err(DecodeError::Truncated { .. })),
                "length {len}"
            );
        }
        assert!(decode(&full).is_ok());
    }

    #[test]
    fn rr_flag_without_interval_is_truncated() {
        assert_eq!(
            decode(&[0x10, 60]),
            Err(DecodeError::Truncated {
                expected: 4,
                actual: 2
            })
        );
    }

    #[test]
    fn rejects_trailing_bytes() {
        assert_eq!(
            decode(&[0x00, 60, 0x00]),
            Err(DecodeError::TrailingBytes {
                expected: 2,
                actual: 3
            })
        );
        // An odd octet after the RR-intervals.
        assert_eq!(
            decode(&[0x10, 60, 0x00, 0x04, 0x07]),
            Err(DecodeError::TrailingBytes {
                expected: 4,
                actual: 5
            })
        );
    }

    #[test]
    fn rejects_reserved_flags() {
        for bit in 5..8 {
            let flags = 1u8 << bit;
            assert_eq!(
                decode(&[flags, 60]),
                Err(DecodeError::ReservedFlags {
                    flags: u16::from(flags)
                })
            );
        }
    }

    #[test]
    fn encode_round_trips_and_picks_the_format() {
        for m in [
            bpm_only(0),
            bpm_only(255),
            bpm_only(256),
            bpm_only(u16::MAX),
            HeartRateMeasurement {
                bpm: 142,
                contact: Some(false),
                energy_kj: Some(0),
                rr_intervals_1024: vec![0, 1, u16::MAX],
            },
        ] {
            let bytes = m.encode();
            assert_eq!(bytes[0] & VALUE_UINT16 != 0, m.bpm > 255);
            assert_eq!(decode(&bytes), Ok(m));
        }
        assert_eq!(bpm_only(72).encode(), [0x00, 72]);
        assert_eq!(
            HeartRateMeasurement {
                bpm: 72,
                contact: Some(true),
                ..HeartRateMeasurement::default()
            }
            .encode(),
            [0x06, 72]
        );
    }

    #[test]
    fn body_sensor_location_values() {
        assert_eq!(
            BodySensorLocation::decode(&[1]),
            Ok(BodySensorLocation::Chest)
        );
        assert_eq!(
            BodySensorLocation::decode(&[2]).map(BodySensorLocation::word),
            Ok("wrist")
        );
        assert_eq!(
            BodySensorLocation::decode(&[0]),
            Ok(BodySensorLocation::Other)
        );
        assert_eq!(
            BodySensorLocation::decode(&[6]),
            Ok(BodySensorLocation::Foot)
        );
        assert_eq!(
            BodySensorLocation::decode(&[7]),
            Ok(BodySensorLocation::Reserved(7))
        );
        assert_eq!(
            BodySensorLocation::decode(&[0xFF]),
            Ok(BodySensorLocation::Reserved(0xFF))
        );
    }

    #[test]
    fn body_sensor_location_rejects_bad_lengths() {
        assert!(matches!(
            BodySensorLocation::decode(&[]),
            Err(DecodeError::Truncated { .. })
        ));
        assert!(matches!(
            BodySensorLocation::decode(&[1, 0]),
            Err(DecodeError::TrailingBytes { .. })
        ));
    }
}
