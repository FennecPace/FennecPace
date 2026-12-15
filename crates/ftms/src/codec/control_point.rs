//! Fitness Machine Control Point (`0x2AD9`, write + indicate).
//!
//! A write is one op code octet followed by its parameter (FTMS §4.16, Table 4.14). The server
//! answers each procedure with an indication `0x80, request op code, result code` (FTMS
//! §4.16.2.22, Table 4.23); only Spin Down adds a response parameter, which a treadmill does not
//! use and [`Response`] does not model.
//!
//! [`Request`] covers the procedures a treadmill client uses: Request Control, Reset, Set Target
//! Speed, Set Target Inclination, Start or Resume, Stop or Pause. The other op codes in
//! [`OpCode`] are listed for completeness; [`Request::decode`] reports them as
//! [`DecodeError::UnsupportedOpCode`].
//!
//! Which commands FennecPace sends at all, and what Stop and Pause mean, depends on a probe of
//! the machine: if it has no Stop and Pause, Stop ramps to the machine minimum and Pause holds
//! the plan timer only. The safety rule "every write is acknowledged or surfaced" is enforced in
//! [`crate::session`], using [`ResultCode`].

use std::error::Error;
use std::fmt;

use super::{DecodeError, Reader};

/// A control point op code (FTMS §4.16.1, Table 4.15). Values `0x15` to `0x7F` and `0x81` to
/// `0xFF` are reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[repr(u8)]
pub enum OpCode {
    /// Request Control. Must succeed before any other procedure is accepted (FTMS §4.16.2).
    RequestControl = 0x00,
    /// Reset. Also ends the client's control permission (FTMS §4.16.2.1).
    Reset = 0x01,
    /// Set Target Speed, `uint16` in 0.01 km/h.
    SetTargetSpeed = 0x02,
    /// Set Target Inclination, `sint16` in 0.1 %.
    SetTargetInclination = 0x03,
    /// Set Target Resistance Level, `uint8` in 0.1.
    SetTargetResistance = 0x04,
    /// Set Target Power, `sint16` in W.
    SetTargetPower = 0x05,
    /// Set Target Heart Rate, `uint8` in BPM.
    SetTargetHeartRate = 0x06,
    /// Start or Resume.
    StartOrResume = 0x07,
    /// Stop or Pause. The parameter selects which, see [`StopKind`].
    StopOrPause = 0x08,
    /// Set Targeted Expended Energy, `uint16` in kcal.
    SetTargetedExpendedEnergy = 0x09,
    /// Set Targeted Number of Steps, `uint16`.
    SetTargetedSteps = 0x0A,
    /// Set Targeted Number of Strides, `uint16`.
    SetTargetedStrides = 0x0B,
    /// Set Targeted Distance, `uint24` in m.
    SetTargetedDistance = 0x0C,
    /// Set Targeted Training Time, `uint16` in s.
    SetTargetedTrainingTime = 0x0D,
    /// Set Targeted Time in Two Heart Rate Zones.
    SetTargetedTimeInTwoHrZones = 0x0E,
    /// Set Targeted Time in Three Heart Rate Zones.
    SetTargetedTimeInThreeHrZones = 0x0F,
    /// Set Targeted Time in Five Heart Rate Zones.
    SetTargetedTimeInFiveHrZones = 0x10,
    /// Set Indoor Bike Simulation Parameters.
    SetIndoorBikeSimulation = 0x11,
    /// Set Wheel Circumference, `uint16` in 0.1 mm.
    SetWheelCircumference = 0x12,
    /// Spin Down Control.
    SpinDownControl = 0x13,
    /// Set Targeted Cadence, `uint16` in 0.5 per minute.
    SetTargetedCadence = 0x14,
    /// Response Code. First octet of every response indication.
    ResponseCode = 0x80,
}

impl From<OpCode> for u8 {
    fn from(op: OpCode) -> Self {
        op as u8
    }
}

impl TryFrom<u8> for OpCode {
    type Error = UnknownOpCode;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Ok(match value {
            0x00 => Self::RequestControl,
            0x01 => Self::Reset,
            0x02 => Self::SetTargetSpeed,
            0x03 => Self::SetTargetInclination,
            0x04 => Self::SetTargetResistance,
            0x05 => Self::SetTargetPower,
            0x06 => Self::SetTargetHeartRate,
            0x07 => Self::StartOrResume,
            0x08 => Self::StopOrPause,
            0x09 => Self::SetTargetedExpendedEnergy,
            0x0A => Self::SetTargetedSteps,
            0x0B => Self::SetTargetedStrides,
            0x0C => Self::SetTargetedDistance,
            0x0D => Self::SetTargetedTrainingTime,
            0x0E => Self::SetTargetedTimeInTwoHrZones,
            0x0F => Self::SetTargetedTimeInThreeHrZones,
            0x10 => Self::SetTargetedTimeInFiveHrZones,
            0x11 => Self::SetIndoorBikeSimulation,
            0x12 => Self::SetWheelCircumference,
            0x13 => Self::SpinDownControl,
            0x14 => Self::SetTargetedCadence,
            0x80 => Self::ResponseCode,
            other => return Err(UnknownOpCode(other)),
        })
    }
}

/// The octet is a reserved op code. Holds the octet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnknownOpCode(pub u8);

impl fmt::Display for UnknownOpCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown control point op code 0x{:02x}", self.0)
    }
}

impl Error for UnknownOpCode {}

/// The result code in a control point response indication (FTMS §4.16.2.22, Table 4.24).
/// `0x00` and `0x06` to `0xFF` are reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[repr(u8)]
pub enum ResultCode {
    /// The procedure was carried out.
    Success = 0x01,
    /// The op code is reserved or the server does not support it.
    OpCodeNotSupported = 0x02,
    /// The parameter is improperly formatted or outside the supported range.
    InvalidParameter = 0x03,
    /// The procedure failed, for example Start while already started or Stop while stopped.
    OperationFailed = 0x04,
    /// The server does not grant this client control.
    ControlNotPermitted = 0x05,
}

impl From<ResultCode> for u8 {
    fn from(code: ResultCode) -> Self {
        code as u8
    }
}

impl TryFrom<u8> for ResultCode {
    type Error = UnknownResultCode;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::Success),
            0x02 => Ok(Self::OpCodeNotSupported),
            0x03 => Ok(Self::InvalidParameter),
            0x04 => Ok(Self::OperationFailed),
            0x05 => Ok(Self::ControlNotPermitted),
            other => Err(UnknownResultCode(other)),
        }
    }
}

/// The octet is a reserved result code. Holds the octet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnknownResultCode(pub u8);

impl fmt::Display for UnknownResultCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown control point result code 0x{:02x}", self.0)
    }
}

impl Error for UnknownResultCode {}

/// The Control Information parameter of Stop or Pause (FTMS §4.16.2.9, Table 4.16), also the
/// parameter of the "stopped or paused by the user" status (FTMS §4.17, Table 4.26).
/// `0x00` and `0x03` to `0xFF` are reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum StopKind {
    /// Stop.
    Stop = 0x01,
    /// Pause.
    Pause = 0x02,
}

impl StopKind {
    pub(crate) fn from_octet(value: u8, op_code: u8) -> Result<Self, DecodeError> {
        match value {
            0x01 => Ok(Self::Stop),
            0x02 => Ok(Self::Pause),
            _ => Err(DecodeError::InvalidParameter { op_code }),
        }
    }
}

impl From<StopKind> for u8 {
    fn from(kind: StopKind) -> Self {
        kind as u8
    }
}

/// A control point write that a treadmill client sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Request {
    /// Request Control, no parameter.
    RequestControl,
    /// Reset, no parameter.
    Reset,
    /// Set Target Speed, in 0.01 km/h.
    SetTargetSpeed(u16),
    /// Set Target Inclination, in 0.1 %.
    SetTargetInclination(i16),
    /// Start or Resume, no parameter.
    StartOrResume,
    /// Stop or Pause.
    StopOrPause(StopKind),
}

impl Request {
    /// The op code of this request.
    #[must_use]
    pub const fn op_code(&self) -> OpCode {
        match self {
            Self::RequestControl => OpCode::RequestControl,
            Self::Reset => OpCode::Reset,
            Self::SetTargetSpeed(_) => OpCode::SetTargetSpeed,
            Self::SetTargetInclination(_) => OpCode::SetTargetInclination,
            Self::StartOrResume => OpCode::StartOrResume,
            Self::StopOrPause(_) => OpCode::StopOrPause,
        }
    }

    /// Encodes the value to write to the control point.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![u8::from(self.op_code())];
        match self {
            Self::RequestControl | Self::Reset | Self::StartOrResume => {}
            Self::SetTargetSpeed(speed) => out.extend_from_slice(&speed.to_le_bytes()),
            Self::SetTargetInclination(incline) => out.extend_from_slice(&incline.to_le_bytes()),
            Self::StopOrPause(kind) => out.push(u8::from(*kind)),
        }
        out
    }

    /// Decodes a control point write, as the server sees it.
    ///
    /// # Errors
    ///
    /// - [`DecodeError::Truncated`] for an empty write.
    /// - [`DecodeError::UnsupportedOpCode`] for a reserved op code, `0x80`, or an op code outside
    ///   the six in [`Request`]. A server answers these with [`ResultCode::OpCodeNotSupported`].
    /// - [`DecodeError::Truncated`], [`DecodeError::TrailingBytes`] or
    ///   [`DecodeError::InvalidParameter`] for a malformed parameter of a known op code. A server
    ///   answers these with [`ResultCode::InvalidParameter`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let op = r.u8()?;
        let request = match OpCode::try_from(op) {
            Ok(OpCode::RequestControl) => Self::RequestControl,
            Ok(OpCode::Reset) => Self::Reset,
            Ok(OpCode::SetTargetSpeed) => Self::SetTargetSpeed(r.u16()?),
            Ok(OpCode::SetTargetInclination) => Self::SetTargetInclination(r.i16()?),
            Ok(OpCode::StartOrResume) => Self::StartOrResume,
            Ok(OpCode::StopOrPause) => Self::StopOrPause(StopKind::from_octet(r.u8()?, op)?),
            Ok(_) | Err(_) => return Err(DecodeError::UnsupportedOpCode(op)),
        };
        r.finish()?;
        Ok(request)
    }
}

/// A control point response indication (FTMS §4.16.2.22, Table 4.23), without response
/// parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Response {
    /// The op code octet of the request being answered. Raw, because a server also answers
    /// writes with reserved op codes.
    pub request_op_code: u8,
    /// The outcome.
    pub result: ResultCode,
}

impl Response {
    /// Size of the indication in octets.
    pub const LEN: usize = 3;

    /// Decodes a response indication. Octets after the result code are ignored: a response
    /// parameter, or what a console appends.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] below 3 octets,
    /// [`DecodeError::UnsupportedOpCode`] if the first octet is not `0x80`,
    /// [`DecodeError::UnknownResultCode`] for a reserved result code.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let op = r.u8()?;
        if op != u8::from(OpCode::ResponseCode) {
            return Err(DecodeError::UnsupportedOpCode(op));
        }
        let request_op_code = r.u8()?;
        let code = r.u8()?;
        let result = ResultCode::try_from(code)
            .map_err(|UnknownResultCode(c)| DecodeError::UnknownResultCode(c))?;
        Ok(Self {
            request_op_code,
            result,
        })
    }

    /// Encodes the indication.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::LEN] {
        [
            u8::from(OpCode::ResponseCode),
            self.request_op_code,
            u8::from(self.result),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESULT_CODES: [ResultCode; 5] = [
        ResultCode::Success,
        ResultCode::OpCodeNotSupported,
        ResultCode::InvalidParameter,
        ResultCode::OperationFailed,
        ResultCode::ControlNotPermitted,
    ];

    #[test]
    fn every_defined_op_code_round_trips_and_reserved_ones_fail() {
        for byte in 0..=u8::MAX {
            let defined = byte <= 0x14 || byte == 0x80;
            match OpCode::try_from(byte) {
                Ok(op) => {
                    assert!(defined, "0x{byte:02x}");
                    assert_eq!(u8::from(op), byte);
                }
                Err(UnknownOpCode(b)) => {
                    assert!(!defined, "0x{byte:02x}");
                    assert_eq!(b, byte);
                }
            }
        }
    }

    #[test]
    fn result_code_round_trips_through_u8() {
        for code in RESULT_CODES {
            assert_eq!(ResultCode::try_from(u8::from(code)), Ok(code));
        }
    }

    #[test]
    fn result_code_rejects_reserved_bytes() {
        assert_eq!(ResultCode::try_from(0x00), Err(UnknownResultCode(0x00)));
        assert_eq!(ResultCode::try_from(0x06), Err(UnknownResultCode(0x06)));
        assert_eq!(ResultCode::try_from(0xFF), Err(UnknownResultCode(0xFF)));
    }

    #[test]
    fn unknown_codes_display_in_hex() {
        assert_eq!(
            UnknownOpCode(0x15).to_string(),
            "unknown control point op code 0x15"
        );
        assert_eq!(
            UnknownResultCode(0x06).to_string(),
            "unknown control point result code 0x06"
        );
    }

    #[test]
    fn decodes_hand_built_requests() {
        assert_eq!(Request::decode(&[0x00]), Ok(Request::RequestControl));
        assert_eq!(Request::decode(&[0x01]), Ok(Request::Reset));
        // 10.00 km/h = 1000 = 0x03E8 (the FTMS Appendix 2 example value).
        assert_eq!(
            Request::decode(&[0x02, 0xE8, 0x03]),
            Ok(Request::SetTargetSpeed(1000))
        );
        // 2.0 % = 20 = 0x0014; -1.0 % = -10 = 0xFFF6.
        assert_eq!(
            Request::decode(&[0x03, 0x14, 0x00]),
            Ok(Request::SetTargetInclination(20))
        );
        assert_eq!(
            Request::decode(&[0x03, 0xF6, 0xFF]),
            Ok(Request::SetTargetInclination(-10))
        );
        assert_eq!(Request::decode(&[0x07]), Ok(Request::StartOrResume));
        assert_eq!(
            Request::decode(&[0x08, 0x01]),
            Ok(Request::StopOrPause(StopKind::Stop))
        );
        assert_eq!(
            Request::decode(&[0x08, 0x02]),
            Ok(Request::StopOrPause(StopKind::Pause))
        );
    }

    #[test]
    fn request_parameter_limits_round_trip() {
        let limits = [
            Request::SetTargetSpeed(0),
            Request::SetTargetSpeed(u16::MAX),
            Request::SetTargetInclination(i16::MIN),
            Request::SetTargetInclination(i16::MAX),
        ];
        for request in limits {
            assert_eq!(Request::decode(&request.encode()), Ok(request));
        }
        assert_eq!(
            Request::SetTargetSpeed(u16::MAX).encode(),
            [0x02, 0xFF, 0xFF]
        );
        assert_eq!(
            Request::SetTargetInclination(i16::MIN).encode(),
            [0x03, 0x00, 0x80]
        );
    }

    #[test]
    fn request_rejects_empty_write() {
        assert_eq!(
            Request::decode(&[]),
            Err(DecodeError::Truncated {
                expected: 1,
                actual: 0
            })
        );
    }

    #[test]
    fn request_rejects_short_and_long_parameters() {
        assert_eq!(
            Request::decode(&[0x02, 0xE8]),
            Err(DecodeError::Truncated {
                expected: 3,
                actual: 2
            })
        );
        assert_eq!(
            Request::decode(&[0x08]),
            Err(DecodeError::Truncated {
                expected: 2,
                actual: 1
            })
        );
        assert_eq!(
            Request::decode(&[0x00, 0x00]),
            Err(DecodeError::TrailingBytes {
                expected: 1,
                actual: 2
            })
        );
        assert_eq!(
            Request::decode(&[0x02, 0xE8, 0x03, 0x00]),
            Err(DecodeError::TrailingBytes {
                expected: 3,
                actual: 4
            })
        );
        assert!(matches!(
            Request::decode(&[0x07; 20]),
            Err(DecodeError::TrailingBytes { .. })
        ));
    }

    #[test]
    fn request_rejects_reserved_stop_parameter() {
        for param in [0x00, 0x03, 0xFF] {
            assert_eq!(
                Request::decode(&[0x08, param]),
                Err(DecodeError::InvalidParameter { op_code: 0x08 })
            );
        }
    }

    #[test]
    fn request_reports_unsupported_op_codes() {
        for op in [0x04, 0x14, 0x15, 0x7F, 0x80, 0xFF] {
            assert_eq!(
                Request::decode(&[op]),
                Err(DecodeError::UnsupportedOpCode(op))
            );
        }
    }

    #[test]
    fn decodes_hand_built_responses() {
        assert_eq!(
            Response::decode(&[0x80, 0x00, 0x01]),
            Ok(Response {
                request_op_code: 0x00,
                result: ResultCode::Success
            })
        );
        assert_eq!(
            Response::decode(&[0x80, 0x02, 0x05]),
            Ok(Response {
                request_op_code: 0x02,
                result: ResultCode::ControlNotPermitted
            })
        );
        assert_eq!(
            Response::decode(&[0x80, 0x15, 0x02]),
            Ok(Response {
                request_op_code: 0x15,
                result: ResultCode::OpCodeNotSupported
            })
        );
    }

    #[test]
    fn response_round_trips_every_result_code() {
        for result in RESULT_CODES {
            let response = Response {
                request_op_code: 0xFF,
                result,
            };
            assert_eq!(Response::decode(&response.encode()), Ok(response));
        }
    }

    #[test]
    fn response_ignores_octets_after_the_result_code() {
        // Request Control granted, as a console answers it.
        assert_eq!(
            Response::decode(&[0x80, 0x00, 0x01, 0x02]),
            Ok(Response {
                request_op_code: 0x00,
                result: ResultCode::Success
            })
        );
        // The appended octet never turns a refusal into anything else.
        assert_eq!(
            Response::decode(&[0x80, 0x00, 0x05, 0x01]),
            Ok(Response {
                request_op_code: 0x00,
                result: ResultCode::ControlNotPermitted
            })
        );
        assert_eq!(
            Response::decode(&[0x80, 0x00, 0x06, 0x01]),
            Err(DecodeError::UnknownResultCode(0x06))
        );
    }

    #[test]
    fn response_rejects_malformed_input() {
        assert!(matches!(
            Response::decode(&[]),
            Err(DecodeError::Truncated { .. })
        ));
        assert_eq!(
            Response::decode(&[0x80]),
            Err(DecodeError::Truncated {
                expected: 2,
                actual: 1
            })
        );
        assert_eq!(
            Response::decode(&[0x80, 0x02]),
            Err(DecodeError::Truncated {
                expected: 3,
                actual: 2
            })
        );
        assert_eq!(
            Response::decode(&[0x00, 0x00, 0x01]),
            Err(DecodeError::UnsupportedOpCode(0x00))
        );
        assert_eq!(
            Response::decode(&[0x80, 0x00, 0x06]),
            Err(DecodeError::UnknownResultCode(0x06))
        );
    }
}
