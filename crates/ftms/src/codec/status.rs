//! Fitness Machine Status characteristic (`0x2ADA`, notify).
//!
//! A value is one op code octet and, depending on the op code, a parameter (FTMS §4.17,
//! Table 4.26). The server notifies changes made on the machine itself, and changes made by
//! *other* clients; it does not echo a change back to the client that made it through the control
//! point (FTMS §4.17.1). These events feed the safety rule "the machine wins" (console changes
//! update the app; the app does not fight), via `fennecpace-core`'s `control::follow`.
//!
//! [`Status`] covers the op codes that matter on a treadmill. The others in Table 4.26 (resistance,
//! power, heart rate, targeted values, bike simulation, wheel circumference, spin down, cadence)
//! decode as [`DecodeError::UnsupportedOpCode`], as do the reserved `0x00` and `0x16` to `0xFE`.

use super::control_point::StopKind;
use super::{DecodeError, Reader};

const RESET: u8 = 0x01;
const STOPPED_OR_PAUSED_BY_USER: u8 = 0x02;
const STOPPED_BY_SAFETY_KEY: u8 = 0x03;
const STARTED_OR_RESUMED_BY_USER: u8 = 0x04;
const TARGET_SPEED_CHANGED: u8 = 0x05;
const TARGET_INCLINE_CHANGED: u8 = 0x06;
const CONTROL_PERMISSION_LOST: u8 = 0xFF;

/// A Fitness Machine Status notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    /// `0x01` Reset.
    Reset,
    /// `0x02` Fitness Machine Stopped or Paused by the User.
    StoppedOrPausedByUser(StopKind),
    /// `0x03` Fitness Machine Stopped by Safety Key.
    StoppedBySafetyKey,
    /// `0x04` Fitness Machine Started or Resumed by the User.
    StartedOrResumedByUser,
    /// `0x05` Target Speed Changed, new target in 0.01 km/h.
    TargetSpeedChanged(u16),
    /// `0x06` Target Incline Changed, new target in 0.1 %.
    TargetInclineChanged(i16),
    /// `0xFF` Control Permission Lost. The client must Request Control again before sending
    /// another procedure (FTMS §4.16.2.1).
    ControlPermissionLost,
}

impl Status {
    /// Decodes a status notification. Octets after the parameter are ignored.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] for a missing op code or parameter,
    /// [`DecodeError::UnsupportedOpCode`] for op codes not in [`Status`],
    /// [`DecodeError::InvalidParameter`] for a reserved Control Information value.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let op = r.u8()?;
        let status = match op {
            RESET => Self::Reset,
            STOPPED_OR_PAUSED_BY_USER => {
                Self::StoppedOrPausedByUser(StopKind::from_octet(r.u8()?, op)?)
            }
            STOPPED_BY_SAFETY_KEY => Self::StoppedBySafetyKey,
            STARTED_OR_RESUMED_BY_USER => Self::StartedOrResumedByUser,
            TARGET_SPEED_CHANGED => Self::TargetSpeedChanged(r.u16()?),
            TARGET_INCLINE_CHANGED => Self::TargetInclineChanged(r.i16()?),
            CONTROL_PERMISSION_LOST => Self::ControlPermissionLost,
            other => return Err(DecodeError::UnsupportedOpCode(other)),
        };
        Ok(status)
    }

    /// Encodes the notification value.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Reset => vec![RESET],
            Self::StoppedOrPausedByUser(kind) => vec![STOPPED_OR_PAUSED_BY_USER, u8::from(*kind)],
            Self::StoppedBySafetyKey => vec![STOPPED_BY_SAFETY_KEY],
            Self::StartedOrResumedByUser => vec![STARTED_OR_RESUMED_BY_USER],
            Self::TargetSpeedChanged(speed) => {
                let [a, b] = speed.to_le_bytes();
                vec![TARGET_SPEED_CHANGED, a, b]
            }
            Self::TargetInclineChanged(incline) => {
                let [a, b] = incline.to_le_bytes();
                vec![TARGET_INCLINE_CHANGED, a, b]
            }
            Self::ControlPermissionLost => vec![CONTROL_PERMISSION_LOST],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_hand_built_values() {
        let cases: [(&[u8], Status); 8] = [
            (&[0x01], Status::Reset),
            (&[0x02, 0x01], Status::StoppedOrPausedByUser(StopKind::Stop)),
            (
                &[0x02, 0x02],
                Status::StoppedOrPausedByUser(StopKind::Pause),
            ),
            (&[0x03], Status::StoppedBySafetyKey),
            (&[0x04], Status::StartedOrResumedByUser),
            // 12.34 km/h = 1234 = 0x04D2.
            (&[0x05, 0xD2, 0x04], Status::TargetSpeedChanged(1234)),
            // -2.5 % = -25 = 0xFFE7.
            (&[0x06, 0xE7, 0xFF], Status::TargetInclineChanged(-25)),
            (&[0xFF], Status::ControlPermissionLost),
        ];
        for (bytes, status) in cases {
            assert_eq!(Status::decode(bytes), Ok(status));
            assert_eq!(status.encode(), bytes);
        }
    }

    #[test]
    fn parameter_limits_round_trip() {
        for status in [
            Status::TargetSpeedChanged(0),
            Status::TargetSpeedChanged(u16::MAX),
            Status::TargetInclineChanged(i16::MIN),
            Status::TargetInclineChanged(i16::MAX),
        ] {
            assert_eq!(Status::decode(&status.encode()), Ok(status));
        }
    }

    #[test]
    fn rejects_truncated_values() {
        assert_eq!(
            Status::decode(&[]),
            Err(DecodeError::Truncated {
                expected: 1,
                actual: 0
            })
        );
        assert_eq!(
            Status::decode(&[0x05]),
            Err(DecodeError::Truncated {
                expected: 3,
                actual: 1
            })
        );
        assert_eq!(
            Status::decode(&[0x05, 0xD2]),
            Err(DecodeError::Truncated {
                expected: 3,
                actual: 2
            })
        );
    }

    #[test]
    fn ignores_octets_after_the_parameter() {
        // With one octet appended, as a console sends them.
        let cases: [(&[u8], Status); 6] = [
            (
                &[0x02, 0x01, 0x01],
                Status::StoppedOrPausedByUser(StopKind::Stop),
            ),
            (
                &[0x02, 0x02, 0x01],
                Status::StoppedOrPausedByUser(StopKind::Pause),
            ),
            (&[0x03, 0x00], Status::StoppedBySafetyKey),
            (&[0x04, 0x01], Status::StartedOrResumedByUser),
            (&[0x05, 0x42, 0x01, 0x01], Status::TargetSpeedChanged(322)),
            (&[0xFF, 0x01], Status::ControlPermissionLost),
        ];
        for (bytes, status) in cases {
            assert_eq!(Status::decode(bytes), Ok(status));
        }
        let mut long = vec![0x03];
        long.resize(600, 0xFF);
        assert_eq!(Status::decode(&long), Ok(Status::StoppedBySafetyKey));
    }

    #[test]
    fn rejects_reserved_and_undecoded_op_codes() {
        for op in [0x00, 0x07, 0x15, 0x16, 0xFE] {
            assert_eq!(
                Status::decode(&[op]),
                Err(DecodeError::UnsupportedOpCode(op))
            );
        }
    }

    #[test]
    fn rejects_reserved_control_information() {
        assert_eq!(
            Status::decode(&[0x02, 0x00]),
            Err(DecodeError::InvalidParameter { op_code: 0x02 })
        );
        assert_eq!(
            Status::decode(&[0x02, 0x03]),
            Err(DecodeError::InvalidParameter { op_code: 0x02 })
        );
    }
}
