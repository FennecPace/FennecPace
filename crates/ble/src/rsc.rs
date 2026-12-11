//! Running Speed and Cadence (RSC) values: the bytes a foot pod sends and the bytes of its
//! control point, encoded and decoded. Pure: no Bluetooth, no I/O.
//!
//! The app uses the encoder to act as a foot pod itself (the phone's own GATT server, on
//! Android). The decoder is for reading a device that offers this service; nothing uses it yet.
//!
//! # Sources
//!
//! Every number here is taken from the Bluetooth SIG:
//!
//! - Running Speed and Cadence Service 1.0.1 (RSCS), Table 3.1 (characteristics and their
//!   requirements), §3.1 (RSC Measurement), §3.4 (SC Control Point procedures and errors);
//! - the GATT Specification Supplement entries `org.bluetooth.characteristic.rsc_measurement`,
//!   `.rsc_feature`, `.sc_control_point` and `.sensor_location` (field layout, units, op codes,
//!   response values);
//! - Assigned Numbers (UUIDs `0x1814`, `0x2A53`, `0x2A54`, `0x2A55`, `0x2A5D`).
//!
//! What the service requires, in short: RSC Measurement (notify, with its client
//! configuration descriptor) and RSC Feature (read) are mandatory. Sensor Location is mandatory
//! only with "Multiple Sensor Locations Supported", otherwise optional. The SC Control Point
//! (write and indicate, with its own client configuration descriptor) is mandatory as soon as
//! one of its procedures is supported, and "Total Distance Measurement Supported" makes the Set
//! Cumulative Value procedure mandatory. So a sensor that reports total distance has to offer
//! the control point. No characteristic of the service requires security.
//!
//! Byte order is little-endian throughout.
//!
//! # Limits
//!
//! - Speed is a `uint16` in 1/256 m/s: at most 65535/256 m/s, about 921.6 km/h. A faster
//!   speed saturates there ([`speed_raw`]).
//! - Total distance is a `uint32` in 1/10 m. The service does not allow it to roll over, so a
//!   longer distance saturates at `u32::MAX` (429 496 729.5 m) and stays there
//!   ([`distance_raw`]).
//! - A value shorter than its flags say is an error ([`DecodeError::Truncated`]). Reserved
//!   flag and feature bits are ignored on decode and written as 0. Octets after the last field
//!   are ignored (a later version of the service may append fields).

use std::fmt;

use fennecpace_ftms::uuid::expand;

/// Running Speed and Cadence service.
pub const SERVICE: u16 = 0x1814;
/// RSC Measurement characteristic (notify).
pub const MEASUREMENT: u16 = 0x2A53;
/// RSC Feature characteristic (read).
pub const FEATURE: u16 = 0x2A54;
/// SC Control Point characteristic (write, indicate).
pub const CONTROL_POINT: u16 = 0x2A55;
/// Sensor Location characteristic (read).
pub const SENSOR_LOCATION: u16 = 0x2A5D;
/// Client Characteristic Configuration descriptor.
pub const CLIENT_CONFIGURATION: u16 = 0x2902;

/// Full UUID of [`SERVICE`].
pub const SERVICE_UUID: u128 = expand(SERVICE);
/// Full UUID of [`MEASUREMENT`].
pub const MEASUREMENT_UUID: u128 = expand(MEASUREMENT);
/// Full UUID of [`FEATURE`].
pub const FEATURE_UUID: u128 = expand(FEATURE);
/// Full UUID of [`CONTROL_POINT`].
pub const CONTROL_POINT_UUID: u128 = expand(CONTROL_POINT);
/// Full UUID of [`SENSOR_LOCATION`].
pub const SENSOR_LOCATION_UUID: u128 = expand(SENSOR_LOCATION);

/// Sensor Location value "Top of shoe" (GATT Specification Supplement, Sensor Location).
pub const LOCATION_TOP_OF_SHOE: u8 = 1;
/// Sensor Location value "In shoe".
pub const LOCATION_IN_SHOE: u8 = 2;

/// RSC Measurement flag: Instantaneous Stride Length present.
pub const FLAG_STRIDE_LENGTH: u8 = 1 << 0;
/// RSC Measurement flag: Total Distance present.
pub const FLAG_TOTAL_DISTANCE: u8 = 1 << 1;
/// RSC Measurement flag: Walking or Running Status, 0 walking, 1 running.
pub const FLAG_RUNNING: u8 = 1 << 2;
/// The RSC Measurement flags defined by the service; bits 3 to 7 are reserved.
const FLAGS_DEFINED: u8 = FLAG_STRIDE_LENGTH | FLAG_TOTAL_DISTANCE | FLAG_RUNNING;

/// Speed from which the app's foot pod reports "running" instead of "walking", 0.01 km/h:
/// 8.0 km/h. Chosen, not taken from the service, which leaves the split to the sensor.
pub const RUNNING_FROM: u16 = 800;

/// Shortest RSC Measurement: flags, speed, cadence.
pub const MEASUREMENT_MIN_LEN: usize = 4;
/// Longest RSC Measurement: every optional field present.
pub const MEASUREMENT_MAX_LEN: usize = 10;

/// Decoding failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecodeError {
    /// The value is shorter than its own flags (or op code) say: `needed` octets, `got`.
    Truncated {
        /// Octets the value needs.
        needed: usize,
        /// Octets it has.
        got: usize,
    },
    /// An SC Control Point answer must start with the Response Code op code; this one starts
    /// with another.
    NotAResponse(u8),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { needed, got } => {
                write!(f, "value too short: {got} octets, {needed} needed")
            }
            Self::NotAResponse(op) => write!(f, "op code {op:#04x} is not a response"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Fails unless `value` has at least `needed` octets.
const fn need(value: &[u8], needed: usize) -> Result<(), DecodeError> {
    if value.len() < needed {
        Err(DecodeError::Truncated {
            needed,
            got: value.len(),
        })
    } else {
        Ok(())
    }
}

// --- RSC Feature -------------------------------------------------------------------------------

/// The RSC Feature characteristic: what the sensor supports. A `uint16` bit field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Features(u16);

impl Features {
    /// Instantaneous Stride Length Measurement Supported.
    pub const STRIDE_LENGTH: Self = Self(1 << 0);
    /// Total Distance Measurement Supported. Makes the SC Control Point and its Set Cumulative
    /// Value procedure mandatory.
    pub const TOTAL_DISTANCE: Self = Self(1 << 1);
    /// Walking or Running Status Supported.
    pub const WALKING_OR_RUNNING: Self = Self(1 << 2);
    /// Calibration Procedure Supported.
    pub const CALIBRATION: Self = Self(1 << 3);
    /// Multiple Sensor Locations Supported. Makes Sensor Location mandatory.
    pub const MULTIPLE_LOCATIONS: Self = Self(1 << 4);
    /// The bits defined by the service; bits 5 to 15 are reserved.
    const DEFINED: u16 = 0x001F;

    /// No feature.
    pub const NONE: Self = Self(0);

    /// The features of the app's foot pod: total distance and walking or running status.
    pub const FOOT_POD: Self = Self(Self::TOTAL_DISTANCE.0 | Self::WALKING_OR_RUNNING.0);

    /// Both sets of features.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every feature of `other` is in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The raw bits.
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// The characteristic's value. Reserved bits are written as 0.
    #[must_use]
    pub const fn encode(self) -> [u8; 2] {
        (self.0 & Self::DEFINED).to_le_bytes()
    }

    /// Reads the characteristic's value. Reserved bits are ignored, octets after the first two
    /// too.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] for fewer than two octets.
    pub const fn decode(value: &[u8]) -> Result<Self, DecodeError> {
        if let Err(error) = need(value, 2) {
            return Err(error);
        }
        Ok(Self(
            u16::from_le_bytes([value[0], value[1]]) & Self::DEFINED,
        ))
    }
}

// --- RSC Measurement ---------------------------------------------------------------------------

/// One RSC Measurement, in the units of the characteristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Measurement {
    /// Instantaneous Speed, 1/256 m/s.
    pub speed: u16,
    /// Instantaneous Cadence, 1/min (steps per minute).
    pub cadence: u8,
    /// Instantaneous Stride Length, 1/100 m; `None`: not present.
    pub stride_length: Option<u16>,
    /// Total Distance, 1/10 m; `None`: not present.
    pub total_distance: Option<u32>,
    /// Walking or Running Status: `true` running, `false` walking (and the value a sensor
    /// without the feature sends).
    pub running: bool,
}

impl Measurement {
    /// The characteristic's value: flags, speed, cadence, then the present optional fields in
    /// the order of the flags. 4 to 10 octets.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut flags = 0;
        if self.stride_length.is_some() {
            flags |= FLAG_STRIDE_LENGTH;
        }
        if self.total_distance.is_some() {
            flags |= FLAG_TOTAL_DISTANCE;
        }
        if self.running {
            flags |= FLAG_RUNNING;
        }
        let mut out = Vec::with_capacity(MEASUREMENT_MAX_LEN);
        out.push(flags);
        out.extend_from_slice(&self.speed.to_le_bytes());
        out.push(self.cadence);
        if let Some(stride) = self.stride_length {
            out.extend_from_slice(&stride.to_le_bytes());
        }
        if let Some(distance) = self.total_distance {
            out.extend_from_slice(&distance.to_le_bytes());
        }
        out
    }

    /// Reads the characteristic's value. Reserved flag bits are ignored, octets after the last
    /// present field too.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the value is shorter than its flags say.
    pub fn decode(value: &[u8]) -> Result<Self, DecodeError> {
        need(value, MEASUREMENT_MIN_LEN)?;
        let flags = value[0] & FLAGS_DEFINED;
        let mut needed = MEASUREMENT_MIN_LEN;
        if flags & FLAG_STRIDE_LENGTH != 0 {
            needed += 2;
        }
        if flags & FLAG_TOTAL_DISTANCE != 0 {
            needed += 4;
        }
        need(value, needed)?;
        let mut at = MEASUREMENT_MIN_LEN;
        let stride_length = (flags & FLAG_STRIDE_LENGTH != 0).then(|| {
            let stride = u16::from_le_bytes([value[at], value[at + 1]]);
            at += 2;
            stride
        });
        let total_distance = (flags & FLAG_TOTAL_DISTANCE != 0)
            .then(|| u32::from_le_bytes([value[at], value[at + 1], value[at + 2], value[at + 3]]));
        Ok(Self {
            speed: u16::from_le_bytes([value[1], value[2]]),
            cadence: value[3],
            stride_length,
            total_distance,
            running: flags & FLAG_RUNNING != 0,
        })
    }
}

// --- unit conversions --------------------------------------------------------------------------

/// Speed in the app's unit (0.01 km/h) as RSC speed (1/256 m/s), rounded to the nearest raw
/// unit, halves up. Exact integer arithmetic: 0.01 km/h is 1/360 m/s, so raw = v * 256 / 360 =
/// v * 32 / 45. Saturates at `u16::MAX` (about 921.6 km/h).
#[must_use]
pub fn speed_raw(centi_kmh: u32) -> u16 {
    let raw = (u64::from(centi_kmh) * 64 + 45) / 90;
    u16::try_from(raw).unwrap_or(u16::MAX)
}

/// RSC speed (1/256 m/s) in the app's unit (0.01 km/h), rounded to the nearest, halves up:
/// v = raw * 45 / 32. Never overflows: at most 92 159.
#[must_use]
pub fn speed_centi_kmh(raw: u16) -> u32 {
    (u32::from(raw) * 90 + 32) / 64
}

/// Distance in metres as RSC total distance (1/10 m): exact, times 10. The service does not
/// allow the value to roll over, so it saturates at `u32::MAX`.
#[must_use]
pub const fn distance_raw(metres: u32) -> u32 {
    metres.saturating_mul(10)
}

/// RSC total distance (1/10 m) in whole metres, rounded down.
#[must_use]
pub const fn distance_metres(raw: u32) -> u32 {
    raw / 10
}

// --- SC Control Point --------------------------------------------------------------------------

/// Op code: Set Cumulative Value (parameter: the new total distance, `uint32`, 1/10 m).
pub const OP_SET_CUMULATIVE_VALUE: u8 = 0x01;
/// Op code: Start Sensor Calibration (no parameter).
pub const OP_START_CALIBRATION: u8 = 0x02;
/// Op code: Update Sensor Location (parameter: a Sensor Location, `uint8`).
pub const OP_UPDATE_SENSOR_LOCATION: u8 = 0x03;
/// Op code: Request Supported Sensor Locations (no parameter).
pub const OP_REQUEST_SUPPORTED_LOCATIONS: u8 = 0x04;
/// Op code of every answer: Response Code.
pub const OP_RESPONSE_CODE: u8 = 0x10;

/// ATT error the server answers a control point write with while a procedure is running
/// (RSCS §3.4).
pub const ATT_PROCEDURE_ALREADY_IN_PROGRESS: u8 = 0x80;
/// ATT error the server answers a control point write with when the client has not enabled
/// indications on the control point (RSCS §3.4).
pub const ATT_CCCD_IMPROPERLY_CONFIGURED: u8 = 0x81;

/// A request written to the SC Control Point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlRequest {
    /// Set Cumulative Value: the new total distance, 1/10 m.
    SetCumulativeValue(u32),
    /// Start Sensor Calibration.
    StartCalibration,
    /// Update Sensor Location to this location.
    UpdateSensorLocation(u8),
    /// Request Supported Sensor Locations.
    RequestSupportedLocations,
    /// Any other op code (reserved, or a response code written by mistake).
    Other(u8),
}

impl ControlRequest {
    /// The op code.
    #[must_use]
    pub const fn op_code(self) -> u8 {
        match self {
            Self::SetCumulativeValue(_) => OP_SET_CUMULATIVE_VALUE,
            Self::StartCalibration => OP_START_CALIBRATION,
            Self::UpdateSensorLocation(_) => OP_UPDATE_SENSOR_LOCATION,
            Self::RequestSupportedLocations => OP_REQUEST_SUPPORTED_LOCATIONS,
            Self::Other(op) => op,
        }
    }

    /// The written value: op code, then the parameter.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut out = vec![self.op_code()];
        match self {
            Self::SetCumulativeValue(value) => out.extend_from_slice(&value.to_le_bytes()),
            Self::UpdateSensorLocation(location) => out.push(location),
            Self::StartCalibration | Self::RequestSupportedLocations | Self::Other(_) => {}
        }
        out
    }

    /// Reads a written value. Octets after the parameter are ignored.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] for an empty value or a parameter shorter than its op code
    /// needs.
    pub fn decode(value: &[u8]) -> Result<Self, DecodeError> {
        need(value, 1)?;
        Ok(match value[0] {
            OP_SET_CUMULATIVE_VALUE => {
                need(value, 5)?;
                Self::SetCumulativeValue(u32::from_le_bytes([
                    value[1], value[2], value[3], value[4],
                ]))
            }
            OP_START_CALIBRATION => Self::StartCalibration,
            OP_UPDATE_SENSOR_LOCATION => {
                need(value, 2)?;
                Self::UpdateSensorLocation(value[1])
            }
            OP_REQUEST_SUPPORTED_LOCATIONS => Self::RequestSupportedLocations,
            op => Self::Other(op),
        })
    }
}

/// Response Value of an SC Control Point answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResponseValue {
    /// 0x01 Success.
    Success,
    /// 0x02 Op Code not supported.
    OpCodeNotSupported,
    /// 0x03 Invalid Parameter (the Supplement's "Invalid Operand").
    InvalidParameter,
    /// 0x04 Operation Failed.
    OperationFailed,
    /// Any other value (reserved).
    Other(u8),
}

impl ResponseValue {
    /// The raw value.
    #[must_use]
    pub const fn raw(self) -> u8 {
        match self {
            Self::Success => 0x01,
            Self::OpCodeNotSupported => 0x02,
            Self::InvalidParameter => 0x03,
            Self::OperationFailed => 0x04,
            Self::Other(raw) => raw,
        }
    }

    /// The value for a raw octet.
    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0x01 => Self::Success,
            0x02 => Self::OpCodeNotSupported,
            0x03 => Self::InvalidParameter,
            0x04 => Self::OperationFailed,
            other => Self::Other(other),
        }
    }
}

/// An SC Control Point answer, sent as an indication.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ControlResponse {
    /// Op code of the request answered.
    pub request: u8,
    /// How it went.
    pub value: ResponseValue,
    /// Response Parameter: the supported locations for a successful Request Supported Sensor
    /// Locations, empty otherwise.
    pub parameter: Vec<u8>,
}

impl ControlResponse {
    /// The answer to `request` as the app's foot pod gives it: Set Cumulative Value succeeds,
    /// every other procedure is not supported (the pod supports neither calibration nor
    /// multiple locations).
    #[must_use]
    pub const fn foot_pod_answer(request: ControlRequest) -> Self {
        let value = match request {
            ControlRequest::SetCumulativeValue(_) => ResponseValue::Success,
            ControlRequest::StartCalibration
            | ControlRequest::UpdateSensorLocation(_)
            | ControlRequest::RequestSupportedLocations
            | ControlRequest::Other(_) => ResponseValue::OpCodeNotSupported,
        };
        Self {
            request: request.op_code(),
            value,
            parameter: Vec::new(),
        }
    }

    /// The indicated value: Response Code, request op code, response value, parameter.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![OP_RESPONSE_CODE, self.request, self.value.raw()];
        out.extend_from_slice(&self.parameter);
        out
    }

    /// Reads an indicated value. Whatever follows the response value is the parameter.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] for fewer than three octets, [`DecodeError::NotAResponse`]
    /// when the first octet is not the Response Code op code.
    pub fn decode(value: &[u8]) -> Result<Self, DecodeError> {
        need(value, 3)?;
        if value[0] != OP_RESPONSE_CODE {
            return Err(DecodeError::NotAResponse(value[0]));
        }
        Ok(Self {
            request: value[1],
            value: ResponseValue::from_raw(value[2]),
            parameter: value[3..].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- identifiers

    #[test]
    fn uuids_are_the_assigned_numbers() {
        assert_eq!(SERVICE_UUID, 0x0000_1814_0000_1000_8000_0080_5f9b_34fb);
        assert_eq!(MEASUREMENT_UUID, 0x0000_2a53_0000_1000_8000_0080_5f9b_34fb);
        assert_eq!(FEATURE_UUID, 0x0000_2a54_0000_1000_8000_0080_5f9b_34fb);
        assert_eq!(
            CONTROL_POINT_UUID,
            0x0000_2a55_0000_1000_8000_0080_5f9b_34fb
        );
        assert_eq!(
            SENSOR_LOCATION_UUID,
            0x0000_2a5d_0000_1000_8000_0080_5f9b_34fb
        );
    }

    // --- features

    #[test]
    fn the_foot_pod_reports_distance_and_walking_or_running() {
        assert_eq!(Features::FOOT_POD.encode(), [0x06, 0x00]);
        assert!(Features::FOOT_POD.contains(Features::TOTAL_DISTANCE));
        assert!(Features::FOOT_POD.contains(Features::WALKING_OR_RUNNING));
        assert!(!Features::FOOT_POD.contains(Features::STRIDE_LENGTH));
        assert!(!Features::FOOT_POD.contains(Features::MULTIPLE_LOCATIONS));
    }

    #[test]
    fn every_feature_bit_round_trips() {
        let all = Features::STRIDE_LENGTH
            .with(Features::TOTAL_DISTANCE)
            .with(Features::WALKING_OR_RUNNING)
            .with(Features::CALIBRATION)
            .with(Features::MULTIPLE_LOCATIONS);
        assert_eq!(all.encode(), [0x1F, 0x00]);
        assert_eq!(Features::decode(&all.encode()), Ok(all));
        assert_eq!(Features::decode(&[0, 0]), Ok(Features::NONE));
    }

    #[test]
    fn reserved_feature_bits_are_ignored() {
        assert_eq!(
            Features::decode(&[0xFF, 0xFF]).map(Features::bits),
            Ok(0x1F)
        );
        assert_eq!(Features(0xFFFF).encode(), [0x1F, 0x00]);
    }

    #[test]
    fn a_truncated_feature_is_an_error() {
        assert_eq!(
            Features::decode(&[]),
            Err(DecodeError::Truncated { needed: 2, got: 0 })
        );
        assert_eq!(
            Features::decode(&[0x06]),
            Err(DecodeError::Truncated { needed: 2, got: 1 })
        );
    }

    #[test]
    fn octets_after_the_feature_are_ignored() {
        assert_eq!(
            Features::decode(&[0x06, 0x00, 0xAA]),
            Ok(Features::FOOT_POD)
        );
    }

    // --- measurement

    /// The example of the report: 10.0 km/h, 1234 m, running, no cadence.
    #[test]
    fn ten_kmh_and_1234_m_encode_to_these_bytes() {
        let m = Measurement {
            speed: speed_raw(1000),
            cadence: 0,
            stride_length: None,
            total_distance: Some(distance_raw(1234)),
            running: true,
        };
        assert_eq!(m.speed, 711);
        assert_eq!(m.encode(), [0x06, 0xC7, 0x02, 0x00, 0x34, 0x30, 0x00, 0x00]);
        assert_eq!(Measurement::decode(&m.encode()), Ok(m));
    }

    #[test]
    fn the_shortest_measurement_has_flags_speed_and_cadence() {
        let m = Measurement {
            speed: 0x0102,
            cadence: 170,
            ..Measurement::default()
        };
        assert_eq!(m.encode(), [0x00, 0x02, 0x01, 170]);
        assert_eq!(Measurement::decode(&m.encode()), Ok(m));
    }

    #[test]
    fn every_field_present_is_ten_octets_in_flag_order() {
        let m = Measurement {
            speed: u16::MAX,
            cadence: u8::MAX,
            stride_length: Some(0x0A0B),
            total_distance: Some(u32::MAX),
            running: false,
        };
        let bytes = m.encode();
        assert_eq!(bytes.len(), MEASUREMENT_MAX_LEN);
        assert_eq!(
            bytes,
            [0x03, 0xFF, 0xFF, 0xFF, 0x0B, 0x0A, 0xFF, 0xFF, 0xFF, 0xFF]
        );
        assert_eq!(Measurement::decode(&bytes), Ok(m));
    }

    #[test]
    fn stride_length_alone_comes_right_after_the_cadence() {
        let bytes = [0x01, 0x00, 0x01, 80, 0x7D, 0x00];
        assert_eq!(
            Measurement::decode(&bytes),
            Ok(Measurement {
                speed: 256,
                cadence: 80,
                stride_length: Some(125),
                total_distance: None,
                running: false,
            })
        );
    }

    #[test]
    fn a_truncated_measurement_is_an_error() {
        assert_eq!(
            Measurement::decode(&[]),
            Err(DecodeError::Truncated { needed: 4, got: 0 })
        );
        assert_eq!(
            Measurement::decode(&[0x00, 0x00, 0x00]),
            Err(DecodeError::Truncated { needed: 4, got: 3 })
        );
        // Total distance announced, one octet of it missing.
        assert_eq!(
            Measurement::decode(&[0x02, 0x00, 0x00, 0x00, 1, 2, 3]),
            Err(DecodeError::Truncated { needed: 8, got: 7 })
        );
        // Both optional fields announced, only the stride length there.
        assert_eq!(
            Measurement::decode(&[0x03, 0x00, 0x00, 0x00, 1, 2]),
            Err(DecodeError::Truncated { needed: 10, got: 6 })
        );
    }

    #[test]
    fn reserved_flag_bits_are_ignored_on_decode() {
        // Bits 3 to 7 set: no field more is read.
        assert_eq!(
            Measurement::decode(&[0xF8, 0x10, 0x00, 90]),
            Ok(Measurement {
                speed: 16,
                cadence: 90,
                ..Measurement::default()
            })
        );
    }

    #[test]
    fn octets_after_the_last_field_are_ignored() {
        assert_eq!(
            Measurement::decode(&[0x04, 0x00, 0x02, 0x00, 0xEE, 0xEE]),
            Ok(Measurement {
                speed: 512,
                running: true,
                ..Measurement::default()
            })
        );
    }

    // --- conversions

    #[test]
    fn speed_zero_is_zero() {
        assert_eq!(speed_raw(0), 0);
        assert_eq!(speed_centi_kmh(0), 0);
    }

    #[test]
    fn one_hundredth_of_a_kmh_rounds_to_one_raw_unit() {
        // 0.01 km/h = 0.711 raw: rounds up to 1. 1 raw = 0.0140625 km/h: rounds to 1.
        assert_eq!(speed_raw(1), 1);
        assert_eq!(speed_centi_kmh(1), 1);
    }

    #[test]
    fn speed_rounds_to_the_nearest_raw_unit_halves_up() {
        // v * 32 / 45: 45 hundredths are exactly 32 raw units.
        assert_eq!(speed_raw(45), 32);
        // 22 hundredths -> 15.64 raw -> 16; 23 -> 16.36 -> 16.
        assert_eq!(speed_raw(22), 16);
        assert_eq!(speed_raw(23), 16);
        // A raw half exactly: v * 32 / 45 = n + 0.5 never happens for an integer v (45 is
        // odd), so check the reverse: raw 16 -> 22.5 hundredths -> 23 (halves up).
        assert_eq!(speed_centi_kmh(16), 23);
    }

    #[test]
    fn typical_speeds_convert() {
        // 8.0 km/h = 2.2222 m/s = 568.9 raw -> 569.
        assert_eq!(speed_raw(800), 569);
        // 12.0 km/h = 3.3333 m/s = 853.3 raw -> 853.
        assert_eq!(speed_raw(1200), 853);
        // 3.6 km/h = 1 m/s = 256 raw exactly.
        assert_eq!(speed_raw(360), 256);
        assert_eq!(speed_centi_kmh(256), 360);
        assert_eq!(speed_centi_kmh(711), 1000);
    }

    #[test]
    fn the_largest_app_speed_fits_without_saturating() {
        assert_eq!(speed_raw(u32::from(u16::MAX)), 46_603);
    }

    #[test]
    fn speed_beyond_the_uint16_range_saturates() {
        // u16::MAX raw is 65535 / 256 m/s = 921.6 km/h = 92 158.6 hundredths.
        assert_eq!(speed_raw(92_157), 65_534);
        // Rounded, not saturated: 65 534.6 and 65 535.3.
        assert_eq!(speed_raw(92_158), u16::MAX);
        assert_eq!(speed_raw(92_159), u16::MAX);
        // 65 536.0: one past the range, saturated.
        assert_eq!(speed_raw(92_160), u16::MAX);
        assert_eq!(speed_raw(u32::MAX), u16::MAX);
        assert_eq!(speed_centi_kmh(u16::MAX), 92_159);
    }

    #[test]
    fn distance_is_exact_tenths_of_a_metre() {
        assert_eq!(distance_raw(0), 0);
        assert_eq!(distance_raw(1), 10);
        assert_eq!(distance_raw(1234), 12_340);
        assert_eq!(distance_raw(42_195), 421_950);
        assert_eq!(distance_metres(12_349), 1234);
        assert_eq!(distance_metres(9), 0);
    }

    /// The service does not allow Total Distance to roll over: it saturates instead.
    #[test]
    fn distance_saturates_instead_of_rolling_over() {
        assert_eq!(distance_raw(429_496_729), 4_294_967_290);
        assert_eq!(distance_raw(429_496_730), u32::MAX);
        assert_eq!(distance_raw(u32::MAX), u32::MAX);
        assert_eq!(distance_metres(u32::MAX), 429_496_729);
    }

    // --- control point

    #[test]
    fn set_cumulative_value_round_trips() {
        let request = ControlRequest::SetCumulativeValue(12_340);
        assert_eq!(request.encode(), [0x01, 0x34, 0x30, 0x00, 0x00]);
        assert_eq!(ControlRequest::decode(&request.encode()), Ok(request));
        let zero = ControlRequest::SetCumulativeValue(0);
        assert_eq!(ControlRequest::decode(&zero.encode()), Ok(zero));
        let max = ControlRequest::SetCumulativeValue(u32::MAX);
        assert_eq!(ControlRequest::decode(&max.encode()), Ok(max));
    }

    #[test]
    fn the_other_requests_round_trip() {
        for request in [
            ControlRequest::StartCalibration,
            ControlRequest::UpdateSensorLocation(LOCATION_IN_SHOE),
            ControlRequest::RequestSupportedLocations,
            ControlRequest::Other(0x00),
            ControlRequest::Other(0x05),
            ControlRequest::Other(OP_RESPONSE_CODE),
            ControlRequest::Other(0xFF),
        ] {
            assert_eq!(ControlRequest::decode(&request.encode()), Ok(request));
        }
        assert_eq!(
            ControlRequest::UpdateSensorLocation(2).encode(),
            [0x03, 0x02]
        );
    }

    #[test]
    fn a_truncated_request_is_an_error() {
        assert_eq!(
            ControlRequest::decode(&[]),
            Err(DecodeError::Truncated { needed: 1, got: 0 })
        );
        assert_eq!(
            ControlRequest::decode(&[0x01, 1, 2, 3]),
            Err(DecodeError::Truncated { needed: 5, got: 4 })
        );
        assert_eq!(
            ControlRequest::decode(&[0x03]),
            Err(DecodeError::Truncated { needed: 2, got: 1 })
        );
    }

    #[test]
    fn the_foot_pod_answers_set_cumulative_value_with_success() {
        let answer = ControlResponse::foot_pod_answer(ControlRequest::SetCumulativeValue(0));
        assert_eq!(answer.encode(), [0x10, 0x01, 0x01]);
    }

    #[test]
    fn the_foot_pod_answers_everything_else_with_op_code_not_supported() {
        for (request, op) in [
            (ControlRequest::StartCalibration, 0x02),
            (ControlRequest::UpdateSensorLocation(1), 0x03),
            (ControlRequest::RequestSupportedLocations, 0x04),
            (ControlRequest::Other(0x7F), 0x7F),
        ] {
            assert_eq!(
                ControlResponse::foot_pod_answer(request).encode(),
                [0x10, op, 0x02]
            );
        }
    }

    #[test]
    fn responses_round_trip_with_their_parameter() {
        let response = ControlResponse {
            request: OP_REQUEST_SUPPORTED_LOCATIONS,
            value: ResponseValue::Success,
            parameter: vec![LOCATION_TOP_OF_SHOE, LOCATION_IN_SHOE],
        };
        assert_eq!(response.encode(), [0x10, 0x04, 0x01, 0x01, 0x02]);
        assert_eq!(ControlResponse::decode(&response.encode()), Ok(response));
        for raw in [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0xFF] {
            assert_eq!(ResponseValue::from_raw(raw).raw(), raw);
        }
    }

    #[test]
    fn a_truncated_or_foreign_response_is_an_error() {
        assert_eq!(
            ControlResponse::decode(&[0x10, 0x01]),
            Err(DecodeError::Truncated { needed: 3, got: 2 })
        );
        assert_eq!(
            ControlResponse::decode(&[0x01, 0x01, 0x01]),
            Err(DecodeError::NotAResponse(0x01))
        );
    }

    #[test]
    fn the_att_errors_are_the_services_own() {
        assert_eq!(ATT_PROCEDURE_ALREADY_IN_PROGRESS, 0x80);
        assert_eq!(ATT_CCCD_IMPROPERLY_CONFIGURED, 0x81);
    }

    #[test]
    fn decode_errors_read_as_plain_words() {
        assert_eq!(
            DecodeError::Truncated { needed: 8, got: 7 }.to_string(),
            "value too short: 7 octets, 8 needed"
        );
        assert_eq!(
            DecodeError::NotAResponse(0x01).to_string(),
            "op code 0x01 is not a response"
        );
    }
}
