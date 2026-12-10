//! Supported Speed Range (`0x2AD4`) and Supported Inclination Range (`0x2AD5`), both read-only.
//!
//! Each value is minimum, maximum and minimum increment, two octets each (GSS §3.232 and §3.228;
//! FTMS §4.11 and §4.12 say when the characteristics are exposed). These values are the machine
//! range that every target is clamped into (safety rule: never write a target outside the
//! machine range), and the increment that targets and paces snap to.
//!
//! A decoded range is guaranteed to have `minimum <= maximum` and a non-zero increment, so code
//! that divides by the increment or iterates the range cannot fail on a malformed value. The
//! specification does not state these constraints; a value that breaks them is rejected as
//! [`DecodeError::InvalidRange`].

use super::{DecodeError, Reader};

/// Supported Speed Range (GSS §3.232): `uint16` minimum, maximum and increment, each in
/// 0.01 km/h.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpeedRange {
    minimum: u16,
    maximum: u16,
    increment: u16,
}

impl SpeedRange {
    /// Size of the value in octets.
    pub const LEN: usize = 6;

    /// Builds a range, all values in 0.01 km/h.
    ///
    /// # Errors
    ///
    /// [`DecodeError::InvalidRange`] if `minimum > maximum` or `increment == 0`.
    pub const fn new(minimum: u16, maximum: u16, increment: u16) -> Result<Self, DecodeError> {
        if minimum > maximum || increment == 0 {
            Err(DecodeError::InvalidRange)
        } else {
            Ok(Self {
                minimum,
                maximum,
                increment,
            })
        }
    }

    /// Lowest speed, in 0.01 km/h.
    #[must_use]
    pub const fn minimum(&self) -> u16 {
        self.minimum
    }

    /// Highest speed, in 0.01 km/h.
    #[must_use]
    pub const fn maximum(&self) -> u16 {
        self.maximum
    }

    /// Smallest speed step, in 0.01 km/h. Never zero.
    #[must_use]
    pub const fn increment(&self) -> u16 {
        self.increment
    }

    /// Whether `speed` (0.01 km/h) lies within minimum and maximum, both inclusive.
    #[must_use]
    pub const fn contains(&self, speed: u16) -> bool {
        self.minimum <= speed && speed <= self.maximum
    }

    /// Decodes the 6-octet characteristic value.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] or [`DecodeError::TrailingBytes`] for a wrong length,
    /// [`DecodeError::InvalidRange`] as for [`SpeedRange::new`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let minimum = reader.u16()?;
        let maximum = reader.u16()?;
        let increment = reader.u16()?;
        reader.finish()?;
        Self::new(minimum, maximum, increment)
    }

    /// Encodes the characteristic value.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::LEN] {
        let [a, b] = self.minimum.to_le_bytes();
        let [c, d] = self.maximum.to_le_bytes();
        let [e, f] = self.increment.to_le_bytes();
        [a, b, c, d, e, f]
    }
}

/// Supported Inclination Range (GSS §3.228): `sint16` minimum and maximum and `uint16` increment,
/// each in 0.1 %.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InclinationRange {
    minimum: i16,
    maximum: i16,
    increment: u16,
}

impl InclinationRange {
    /// Size of the value in octets.
    pub const LEN: usize = 6;

    /// Builds a range, all values in 0.1 %.
    ///
    /// # Errors
    ///
    /// [`DecodeError::InvalidRange`] if `minimum > maximum` or `increment == 0`.
    pub const fn new(minimum: i16, maximum: i16, increment: u16) -> Result<Self, DecodeError> {
        if minimum > maximum || increment == 0 {
            Err(DecodeError::InvalidRange)
        } else {
            Ok(Self {
                minimum,
                maximum,
                increment,
            })
        }
    }

    /// Lowest inclination, in 0.1 %.
    #[must_use]
    pub const fn minimum(&self) -> i16 {
        self.minimum
    }

    /// Highest inclination, in 0.1 %.
    #[must_use]
    pub const fn maximum(&self) -> i16 {
        self.maximum
    }

    /// Smallest inclination step, in 0.1 %. Never zero.
    #[must_use]
    pub const fn increment(&self) -> u16 {
        self.increment
    }

    /// Whether `inclination` (0.1 %) lies within minimum and maximum, both inclusive.
    #[must_use]
    pub const fn contains(&self, inclination: i16) -> bool {
        self.minimum <= inclination && inclination <= self.maximum
    }

    /// Decodes the 6-octet characteristic value.
    ///
    /// # Errors
    ///
    /// As for [`SpeedRange::decode`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let minimum = reader.i16()?;
        let maximum = reader.i16()?;
        let increment = reader.u16()?;
        reader.finish()?;
        Self::new(minimum, maximum, increment)
    }

    /// Encodes the characteristic value.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::LEN] {
        let [a, b] = self.minimum.to_le_bytes();
        let [c, d] = self.maximum.to_le_bytes();
        let [e, f] = self.increment.to_le_bytes();
        [a, b, c, d, e, f]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_hand_built_speed_range() {
        // 1.00 km/h = 100 = 0x0064, 20.00 km/h = 2000 = 0x07D0, 0.10 km/h = 10 = 0x000A.
        let bytes = [0x64, 0x00, 0xD0, 0x07, 0x0A, 0x00];
        let range = SpeedRange::decode(&bytes);
        assert_eq!(range, SpeedRange::new(100, 2000, 10));
        assert_eq!(range.map(|r| r.encode()), Ok(bytes));
    }

    #[test]
    fn decodes_hand_built_inclination_range_with_negative_minimum() {
        // -3.0 % = -30 = 0xFFE2, 15.0 % = 150 = 0x0096, 0.5 % = 5.
        let bytes = [0xE2, 0xFF, 0x96, 0x00, 0x05, 0x00];
        let range = InclinationRange::decode(&bytes);
        assert_eq!(range.map(|r| r.minimum()), Ok(-30));
        assert_eq!(range.map(|r| r.maximum()), Ok(150));
        assert_eq!(range.map(|r| r.increment()), Ok(5));
    }

    #[test]
    fn speed_range_accepts_full_u16_span() {
        let bytes = [0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF];
        let range = SpeedRange::decode(&bytes);
        assert_eq!(range.map(|r| r.maximum()), Ok(u16::MAX));
        assert_eq!(range.map(|r| r.increment()), Ok(u16::MAX));
        assert_eq!(range.map(|r| r.contains(u16::MAX)), Ok(true));
    }

    #[test]
    fn inclination_range_accepts_full_i16_span() {
        let bytes = [0x00, 0x80, 0xFF, 0x7F, 0x01, 0x00];
        let range = InclinationRange::decode(&bytes);
        assert_eq!(range.map(|r| r.minimum()), Ok(i16::MIN));
        assert_eq!(range.map(|r| r.maximum()), Ok(i16::MAX));
        assert_eq!(range.map(|r| r.contains(i16::MIN)), Ok(true));
    }

    #[test]
    fn contains_is_inclusive_at_both_ends() {
        let range = SpeedRange::new(100, 2000, 10);
        assert_eq!(range.map(|r| r.contains(99)), Ok(false));
        assert_eq!(range.map(|r| r.contains(100)), Ok(true));
        assert_eq!(range.map(|r| r.contains(2000)), Ok(true));
        assert_eq!(range.map(|r| r.contains(2001)), Ok(false));
    }

    #[test]
    fn rejects_inverted_range_and_zero_increment() {
        assert_eq!(
            SpeedRange::decode(&[0x02, 0x00, 0x01, 0x00, 0x01, 0x00]),
            Err(DecodeError::InvalidRange)
        );
        assert_eq!(
            SpeedRange::decode(&[0x01, 0x00, 0x02, 0x00, 0x00, 0x00]),
            Err(DecodeError::InvalidRange)
        );
        assert_eq!(
            InclinationRange::new(1, 0, 1),
            Err(DecodeError::InvalidRange)
        );
        assert_eq!(
            InclinationRange::new(0, 0, 0),
            Err(DecodeError::InvalidRange)
        );
    }

    #[test]
    fn rejects_wrong_lengths() {
        for len in [0, 1, 5] {
            assert!(matches!(
                SpeedRange::decode(&vec![0; len]),
                Err(DecodeError::Truncated { actual, .. }) if actual == len
            ));
            assert!(matches!(
                InclinationRange::decode(&vec![0; len]),
                Err(DecodeError::Truncated { actual, .. }) if actual == len
            ));
        }
        assert_eq!(
            SpeedRange::decode(&[0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00]),
            Err(DecodeError::TrailingBytes {
                expected: 6,
                actual: 7
            })
        );
    }
}
