//! Pure encoders and decoders for FTMS payloads, and for the Heart Rate Service payloads of a
//! separate heart-rate sensor ([`heart_rate`]).
//!
//! Every function in this module tree takes bytes or values and returns values or bytes. No I/O,
//! no clocks, no async. Decoders never panic: truncated, oversized or malformed input returns a
//! [`DecodeError`].
//!
//! What a device notifies or indicates (Treadmill Data, Fitness Machine Status, control point
//! responses, Heart Rate Measurement) may carry octets after the last field it announces: some consoles append one to
//! every value. Those octets are ignored; the announced fields must be complete. Everything
//! else, control point requests included, has to have its exact length.
//!
//! Sources, cited per item as "FTMS §x" and "GSS §x":
//!
//! - *Fitness Machine Service* specification v1.0 (2017-02-14), Bluetooth SIG.
//! - *GATT Specification Supplement* (version date 2026-09-09), Bluetooth SIG, for the field
//!   formats that FTMS §4.4, §4.11 and §4.12 delegate to it.
//! - *Supplement to the Bluetooth Core Specification* v16, Part B, for ATT error codes.
//!
//! Multi-octet fields are little endian (FTMS §3.2: least significant octet first).
//!
//! Units on the wire, used unchanged in this API: speed in 0.01 km/h, inclination in 0.1 %,
//! distance in metres, time in seconds.

use std::error::Error;
use std::fmt;

pub mod control_point;
pub mod feature;
pub mod heart_rate;
pub mod range;
pub mod status;
pub mod treadmill_data;

/// Why a payload could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DecodeError {
    /// The payload ended before the last field it announces.
    Truncated {
        /// Length in octets the payload needs to hold the fields it announces.
        expected: usize,
        /// Length in octets that was received.
        actual: usize,
    },
    /// The payload carries octets after the last field it announces.
    TrailingBytes {
        /// Length in octets the announced fields take.
        expected: usize,
        /// Length in octets that was received.
        actual: usize,
    },
    /// A flags field has bits set that the specification reserves. The layout of the rest of the
    /// payload is then unknown.
    ReservedFlags {
        /// The complete flags field.
        flags: u16,
    },
    /// An op code that is reserved, or that the specification defines but this crate does not
    /// decode.
    UnsupportedOpCode(u8),
    /// A result code that the specification reserves.
    UnknownResultCode(u8),
    /// A parameter value that the specification reserves, for example Stop or Pause with `0x00`.
    InvalidParameter {
        /// Op code whose parameter is invalid.
        op_code: u8,
    },
    /// A supported range whose minimum is above its maximum, or whose increment is zero.
    InvalidRange,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { expected, actual } => {
                write!(f, "payload truncated: {actual} of {expected} octets")
            }
            Self::TrailingBytes { expected, actual } => {
                write!(f, "payload too long: {actual} octets, expected {expected}")
            }
            Self::ReservedFlags { flags } => write!(f, "reserved flag bits set in 0x{flags:04x}"),
            Self::UnsupportedOpCode(op) => write!(f, "unsupported op code 0x{op:02x}"),
            Self::UnknownResultCode(code) => write!(f, "unknown result code 0x{code:02x}"),
            Self::InvalidParameter { op_code } => {
                write!(f, "invalid parameter for op code 0x{op_code:02x}")
            }
            Self::InvalidRange => {
                f.write_str("invalid range: minimum above maximum or zero increment")
            }
        }
    }
}

impl Error for DecodeError {}

/// An unsigned 24-bit integer, the `uint24` format of the GATT Specification Supplement.
///
/// Used for Total Distance in Treadmill Data (GSS §3.258). Holding the range in the type means an
/// encoder cannot be handed a value that does not fit in three octets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Uint24(u32);

impl Uint24 {
    /// Zero.
    pub const ZERO: Self = Self(0);
    /// The largest value, `0xFF_FFFF` (16 777 215).
    pub const MAX: Self = Self(0x00FF_FFFF);

    /// Converts, clamping values above [`Uint24::MAX`] to it.
    #[must_use]
    pub const fn saturating_from(value: u32) -> Self {
        if value > Self::MAX.0 {
            Self::MAX
        } else {
            Self(value)
        }
    }

    /// The value as a `u32`.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    fn from_le_bytes(bytes: [u8; 3]) -> Self {
        let [a, b, c] = bytes;
        Self(u32::from_le_bytes([a, b, c, 0]))
    }

    fn to_le_bytes(self) -> [u8; 3] {
        let [a, b, c, _] = self.0.to_le_bytes();
        [a, b, c]
    }
}

impl From<Uint24> for u32 {
    fn from(value: Uint24) -> Self {
        value.0
    }
}

impl TryFrom<u32> for Uint24 {
    type Error = Uint24OutOfRange;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        if value > Self::MAX.0 {
            Err(Uint24OutOfRange(value))
        } else {
            Ok(Self(value))
        }
    }
}

/// The value does not fit in 24 bits. Holds the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Uint24OutOfRange(pub u32);

impl fmt::Display for Uint24OutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} does not fit in 24 bits", self.0)
    }
}

impl Error for Uint24OutOfRange {}

/// Reads little-endian fields from a payload without ever indexing out of bounds.
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let truncated = DecodeError::Truncated {
            expected: self.pos.saturating_add(N),
            actual: self.bytes.len(),
        };
        let end = self.pos.checked_add(N).ok_or(truncated)?;
        let slice = self.bytes.get(self.pos..end).ok_or(truncated)?;
        let array = <[u8; N]>::try_from(slice).map_err(|_| truncated)?;
        self.pos = end;
        Ok(array)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        self.take::<1>().map(|[b]| b)
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        self.take().map(u16::from_le_bytes)
    }

    fn i16(&mut self) -> Result<i16, DecodeError> {
        self.take().map(i16::from_le_bytes)
    }

    fn u24(&mut self) -> Result<Uint24, DecodeError> {
        self.take().map(Uint24::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        self.take().map(u32::from_le_bytes)
    }

    /// Octets not read yet.
    const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    /// Fails with [`DecodeError::TrailingBytes`] if anything is left.
    fn finish(self) -> Result<(), DecodeError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(DecodeError::TrailingBytes {
                expected: self.pos,
                actual: self.bytes.len(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uint24_saturates_and_rejects_above_max() {
        assert_eq!(Uint24::saturating_from(0x0100_0000), Uint24::MAX);
        assert_eq!(Uint24::saturating_from(u32::MAX), Uint24::MAX);
        assert_eq!(
            Uint24::try_from(0x00FF_FFFF).map(u32::from),
            Ok(0x00FF_FFFF)
        );
        assert_eq!(
            Uint24::try_from(0x0100_0000),
            Err(Uint24OutOfRange(0x0100_0000))
        );
    }

    #[test]
    fn uint24_bytes_are_little_endian() {
        assert_eq!(Uint24::from_le_bytes([0x01, 0x02, 0x03]).get(), 0x0003_0201);
        assert_eq!(Uint24::MAX.to_le_bytes(), [0xFF, 0xFF, 0xFF]);
    }

    #[test]
    fn reader_reports_truncation_without_panicking() {
        let mut reader = Reader::new(&[0x01]);
        assert_eq!(
            reader.u16(),
            Err(DecodeError::Truncated {
                expected: 2,
                actual: 1
            })
        );
        assert_eq!(reader.u8(), Ok(0x01));
        assert_eq!(
            reader.u8(),
            Err(DecodeError::Truncated {
                expected: 2,
                actual: 1
            })
        );
    }

    #[test]
    fn reader_finish_rejects_leftovers() {
        let mut reader = Reader::new(&[1, 2, 3]);
        assert_eq!(reader.u16(), Ok(0x0201));
        assert_eq!(
            reader.finish(),
            Err(DecodeError::TrailingBytes {
                expected: 2,
                actual: 3
            })
        );
    }
}
