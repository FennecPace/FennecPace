//! Treadmill Data characteristic (`0x2ACD`, notify).
//!
//! Layout (GSS §3.258, Table 3.387; flags in Table 3.388 and FTMS §4.4.1.1, Table 4.5): a
//! little-endian `uint16` flags field, then the optional fields in the order below, each present
//! only when its flag says so.
//!
//! | Flag bit | Fields (format, unit) |
//! |---|---|
//! | 0 *More Data*, **inverted** | Instantaneous Speed (`uint16`, 0.01 km/h), present when the bit is **0** |
//! | 1 | Average Speed (`uint16`, 0.01 km/h) |
//! | 2 | Total Distance (`uint24`, m) |
//! | 3 | Inclination (`sint16`, 0.1 %), Ramp Angle Setting (`sint16`, 0.1 degree) |
//! | 4 | Positive Elevation Gain, Negative Elevation Gain (`uint16` each, 0.1 m) |
//! | 5 | Instantaneous Pace (`uint16`, s per 500 m) |
//! | 6 | Average Pace (`uint16`, s per 500 m) |
//! | 7 | Total Energy (`uint16`, kcal), Energy per Hour (`uint16`, kcal), Energy per Minute (`uint8`, kcal) |
//! | 8 | Heart Rate (`uint8`, beats per minute) |
//! | 9 | Metabolic Equivalent (`uint8`) |
//! | 10 | Elapsed Time (`uint16`, s) |
//! | 11 | Remaining Time (`uint16`, s) |
//! | 12 | Force on Belt (`sint16`, N), Power Output (`sint16`, W) |
//! | 13 | not in the sources above; some consoles announce a step counter with it, which comes last and is not read |
//! | 14, 15 | reserved |
//!
//! A Data Record too large for one notification is split across several; every part but the
//! last has *More Data* set to 1, so Instantaneous Speed is only in the last part (FTMS §4.19).
//! [`TreadmillData`] is one notification, not a reassembled record.
//!
//! "Data Not Available" special values (FTMS §4.4.1.5 to §4.4.1.18), passed through unchanged:
//! `0x7FFF` for Inclination, Ramp Angle Setting, Force on Belt and Power Output; `0xFFFF` for
//! Total Energy and Energy per Hour; `0xFF` for Energy per Minute.
//!
//! Notes on the sources:
//! - The pace unit is from the current GSS, "Time per 500 meters" in seconds.
//! - Some machines send the pace fields as one octet each. A packet that is short by exactly those
//!   octets is read that way, and its pace, of another unit, is left out.
//! - GSS gives no decimal exponent for Metabolic Equivalent, so it is passed through as the raw
//!   octet.
//! - Neither source says what a server does when Total Distance or Elapsed Time passes its
//!   maximum. The codec only carries values; that choice belongs to the sender.

use super::{DecodeError, Reader, Uint24};

const MORE_DATA: u16 = 1 << 0;
const AVERAGE_SPEED: u16 = 1 << 1;
const TOTAL_DISTANCE: u16 = 1 << 2;
const INCLINATION_AND_RAMP: u16 = 1 << 3;
const ELEVATION_GAIN: u16 = 1 << 4;
const INSTANTANEOUS_PACE: u16 = 1 << 5;
const AVERAGE_PACE: u16 = 1 << 6;
const EXPENDED_ENERGY: u16 = 1 << 7;
const HEART_RATE: u16 = 1 << 8;
const METABOLIC_EQUIVALENT: u16 = 1 << 9;
const ELAPSED_TIME: u16 = 1 << 10;
const REMAINING_TIME: u16 = 1 << 11;
const FORCE_AND_POWER: u16 = 1 << 12;
/// Bits 14 and 15. Bit 13 is let through, see the module's table.
const RESERVED: u16 = 0xC000;

/// The most octets one notification carries at the smallest ATT MTU (23). A packet of this length
/// or more may have been cut by the link, so its length says nothing about its fields.
const SMALLEST_NOTIFICATION: usize = 20;

/// The value FTMS uses for "Data Not Available" in the `sint16` fields Inclination, Ramp Angle
/// Setting, Force on Belt and Power Output (FTMS §4.4.1.5, §4.4.1.6, §4.4.1.17, §4.4.1.18).
pub const SINT16_NOT_AVAILABLE: i16 = 0x7FFF;

/// Inclination and Ramp Angle Setting, sent together (flag bit 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Inclination {
    /// Current inclination in 0.1 %. Positive is uphill.
    pub inclination: i16,
    /// Current ramp angle setting in 0.1 degree.
    pub ramp_angle: i16,
}

/// Positive and Negative Elevation Gain since the session started, in 0.1 m (flag bit 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ElevationGain {
    /// Positive elevation gain in 0.1 m.
    pub positive: u16,
    /// Negative elevation gain in 0.1 m.
    pub negative: u16,
}

/// Expended energy fields, sent together (flag bit 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Energy {
    /// Total energy since the session started, in kcal.
    pub total: u16,
    /// Energy per hour, in kcal.
    pub per_hour: u16,
    /// Energy per minute, in kcal.
    pub per_minute: u8,
}

/// Force on Belt and Power Output, sent together (flag bit 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ForceAndPower {
    /// Force on the belt in newtons. Positive means the user accelerates the belt.
    pub force_on_belt: i16,
    /// Power output in watts.
    pub power_output: i16,
}

/// One Treadmill Data notification. `None` means the field was not in the payload.
///
/// The flags field is not stored: it follows from which fields are present. In particular
/// `instantaneous_speed == None` is exactly *More Data* = 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TreadmillData {
    /// Belt speed in 0.01 km/h.
    pub instantaneous_speed: Option<u16>,
    /// Average speed since the session started, in 0.01 km/h.
    pub average_speed: Option<u16>,
    /// Distance since the session started, in metres.
    pub total_distance: Option<Uint24>,
    /// Inclination and ramp angle.
    pub inclination: Option<Inclination>,
    /// Elevation gain.
    pub elevation_gain: Option<ElevationGain>,
    /// Instantaneous pace in seconds per 500 m.
    pub instantaneous_pace: Option<u16>,
    /// Average pace in seconds per 500 m.
    pub average_pace: Option<u16>,
    /// Expended energy.
    pub energy: Option<Energy>,
    /// Heart rate in beats per minute.
    pub heart_rate: Option<u8>,
    /// Metabolic equivalent, raw octet.
    pub metabolic_equivalent: Option<u8>,
    /// Time since the session started, in seconds.
    pub elapsed_time: Option<u16>,
    /// Remaining time of the selected session, in seconds.
    pub remaining_time: Option<u16>,
    /// Force on belt and power output.
    pub force_and_power: Option<ForceAndPower>,
}

impl TreadmillData {
    /// This record with everything `later` holds, `later` winning: how the parts of one record
    /// split over several notifications are put together.
    #[must_use]
    pub fn with(self, later: Self) -> Self {
        Self {
            instantaneous_speed: later.instantaneous_speed.or(self.instantaneous_speed),
            average_speed: later.average_speed.or(self.average_speed),
            total_distance: later.total_distance.or(self.total_distance),
            inclination: later.inclination.or(self.inclination),
            elevation_gain: later.elevation_gain.or(self.elevation_gain),
            instantaneous_pace: later.instantaneous_pace.or(self.instantaneous_pace),
            average_pace: later.average_pace.or(self.average_pace),
            energy: later.energy.or(self.energy),
            heart_rate: later.heart_rate.or(self.heart_rate),
            metabolic_equivalent: later.metabolic_equivalent.or(self.metabolic_equivalent),
            elapsed_time: later.elapsed_time.or(self.elapsed_time),
            remaining_time: later.remaining_time.or(self.remaining_time),
            force_and_power: later.force_and_power.or(self.force_and_power),
        }
    }

    /// Whether more parts of this record follow (*More Data*): the speed comes with the last.
    #[must_use]
    pub const fn more_follows(&self) -> bool {
        self.instantaneous_speed.is_none()
    }

    /// Decodes one notification, fields strictly in specification order. Octets after the last
    /// announced field are ignored.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] if a field the flags announce is missing or cut short,
    /// [`DecodeError::ReservedFlags`] if bits 14 or 15 are set.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let as_specified = Self::read(&mut r, false);
        if matches!(as_specified, Err(DecodeError::Truncated { .. }))
            && bytes.len() < SMALLEST_NOTIFICATION
        {
            let mut r = Reader::new(bytes);
            if let Ok(data) = Self::read(&mut r, true)
                && r.remaining() == 0
            {
                return Ok(data);
            }
        }
        as_specified
    }

    /// Reads the fields; with `short_pace` the pace fields are one octet each and left out.
    fn read(r: &mut Reader<'_>, short_pace: bool) -> Result<Self, DecodeError> {
        let flags = r.u16()?;
        if flags & RESERVED != 0 {
            return Err(DecodeError::ReservedFlags { flags });
        }
        let pace = |r: &mut Reader<'_>| {
            if short_pace {
                r.u8().map(|_| None)
            } else {
                r.u16().map(Some)
            }
        };
        let has = |bit: u16| flags & bit != 0;
        let data = Self {
            instantaneous_speed: if has(MORE_DATA) { None } else { Some(r.u16()?) },
            average_speed: if has(AVERAGE_SPEED) {
                Some(r.u16()?)
            } else {
                None
            },
            total_distance: if has(TOTAL_DISTANCE) {
                Some(r.u24()?)
            } else {
                None
            },
            inclination: if has(INCLINATION_AND_RAMP) {
                Some(Inclination {
                    inclination: r.i16()?,
                    ramp_angle: r.i16()?,
                })
            } else {
                None
            },
            elevation_gain: if has(ELEVATION_GAIN) {
                Some(ElevationGain {
                    positive: r.u16()?,
                    negative: r.u16()?,
                })
            } else {
                None
            },
            instantaneous_pace: if has(INSTANTANEOUS_PACE) {
                pace(r)?
            } else {
                None
            },
            average_pace: if has(AVERAGE_PACE) { pace(r)? } else { None },
            energy: if has(EXPENDED_ENERGY) {
                Some(Energy {
                    total: r.u16()?,
                    per_hour: r.u16()?,
                    per_minute: r.u8()?,
                })
            } else {
                None
            },
            heart_rate: if has(HEART_RATE) { Some(r.u8()?) } else { None },
            metabolic_equivalent: if has(METABOLIC_EQUIVALENT) {
                Some(r.u8()?)
            } else {
                None
            },
            elapsed_time: if has(ELAPSED_TIME) {
                Some(r.u16()?)
            } else {
                None
            },
            remaining_time: if has(REMAINING_TIME) {
                Some(r.u16()?)
            } else {
                None
            },
            force_and_power: if has(FORCE_AND_POWER) {
                Some(ForceAndPower {
                    force_on_belt: r.i16()?,
                    power_output: r.i16()?,
                })
            } else {
                None
            },
        };
        Ok(data)
    }

    /// Encodes one notification. The flags field is derived from the present fields.
    ///
    /// The result may exceed what fits in one notification at the default ATT MTU when many
    /// fields are present; splitting is the sender's job (FTMS §4.19).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut flags = 0;
        let mut body = Vec::new();
        match self.instantaneous_speed {
            Some(v) => body.extend_from_slice(&v.to_le_bytes()),
            None => flags |= MORE_DATA,
        }
        if let Some(v) = self.average_speed {
            flags |= AVERAGE_SPEED;
            body.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(v) = self.total_distance {
            flags |= TOTAL_DISTANCE;
            body.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(v) = self.inclination {
            flags |= INCLINATION_AND_RAMP;
            body.extend_from_slice(&v.inclination.to_le_bytes());
            body.extend_from_slice(&v.ramp_angle.to_le_bytes());
        }
        if let Some(v) = self.elevation_gain {
            flags |= ELEVATION_GAIN;
            body.extend_from_slice(&v.positive.to_le_bytes());
            body.extend_from_slice(&v.negative.to_le_bytes());
        }
        if let Some(v) = self.instantaneous_pace {
            flags |= INSTANTANEOUS_PACE;
            body.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(v) = self.average_pace {
            flags |= AVERAGE_PACE;
            body.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(v) = self.energy {
            flags |= EXPENDED_ENERGY;
            body.extend_from_slice(&v.total.to_le_bytes());
            body.extend_from_slice(&v.per_hour.to_le_bytes());
            body.push(v.per_minute);
        }
        if let Some(v) = self.heart_rate {
            flags |= HEART_RATE;
            body.push(v);
        }
        if let Some(v) = self.metabolic_equivalent {
            flags |= METABOLIC_EQUIVALENT;
            body.push(v);
        }
        if let Some(v) = self.elapsed_time {
            flags |= ELAPSED_TIME;
            body.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(v) = self.remaining_time {
            flags |= REMAINING_TIME;
            body.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(v) = self.force_and_power {
            flags |= FORCE_AND_POWER;
            body.extend_from_slice(&v.force_on_belt.to_le_bytes());
            body.extend_from_slice(&v.power_output.to_le_bytes());
        }
        let mut out = Vec::with_capacity(body.len().saturating_add(2));
        out.extend_from_slice(&u16::to_le_bytes(flags));
        out.extend_from_slice(&body);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_field() -> TreadmillData {
        TreadmillData {
            instantaneous_speed: Some(1250),
            average_speed: Some(1100),
            total_distance: Uint24::try_from(4321).ok(),
            inclination: Some(Inclination {
                inclination: -15,
                ramp_angle: SINT16_NOT_AVAILABLE,
            }),
            elevation_gain: Some(ElevationGain {
                positive: 120,
                negative: 3,
            }),
            instantaneous_pace: Some(144),
            average_pace: Some(163),
            energy: Some(Energy {
                total: 250,
                per_hour: 0xFFFF,
                per_minute: 0xFF,
            }),
            heart_rate: Some(150),
            metabolic_equivalent: Some(90),
            elapsed_time: Some(1800),
            remaining_time: Some(600),
            force_and_power: Some(ForceAndPower {
                force_on_belt: -20,
                power_output: 250,
            }),
        }
    }

    #[test]
    fn decodes_speed_only() {
        // Flags 0x0000: More Data = 0, so Instantaneous Speed is present. 10.00 km/h = 0x03E8.
        let data = TreadmillData::decode(&[0x00, 0x00, 0xE8, 0x03]);
        assert_eq!(
            data,
            Ok(TreadmillData {
                instantaneous_speed: Some(1000),
                ..TreadmillData::default()
            })
        );
    }

    #[test]
    fn more_data_bit_is_inverted() {
        // Flags 0x0001: More Data = 1, no Instantaneous Speed, no other field.
        assert_eq!(
            TreadmillData::decode(&[0x01, 0x00]),
            Ok(TreadmillData::default())
        );
        assert_eq!(TreadmillData::default().encode(), vec![0x01, 0x00]);
    }

    #[test]
    fn decodes_hand_built_speed_distance_incline_elapsed() {
        // Flags: bit 2 (distance) | bit 3 (incline + ramp) | bit 10 (elapsed) = 0x040C.
        let bytes = [
            0x0C, 0x04, // flags
            0xA4, 0x06, // speed 1700 = 17.00 km/h
            0x39, 0x30, 0x00, // distance 12345 m
            0xFB, 0xFF, // inclination -5 = -0.5 %
            0xFF, 0x7F, // ramp angle not available
            0x10, 0x0E, // elapsed 3600 s
        ];
        let data = TreadmillData::decode(&bytes);
        assert_eq!(
            data,
            Ok(TreadmillData {
                instantaneous_speed: Some(1700),
                total_distance: Uint24::try_from(12345).ok(),
                inclination: Some(Inclination {
                    inclination: -5,
                    ramp_angle: SINT16_NOT_AVAILABLE,
                }),
                elapsed_time: Some(3600),
                ..TreadmillData::default()
            })
        );
    }

    #[test]
    fn decodes_hand_built_every_field_in_spec_order() {
        let bytes = [
            0xFE, 0x1F, // flags: bits 1..=12 set, More Data = 0
            0xE2, 0x04, // instantaneous speed 1250
            0x4C, 0x04, // average speed 1100
            0xE1, 0x10, 0x00, // total distance 4321
            0xF1, 0xFF, // inclination -15
            0xFF, 0x7F, // ramp angle not available
            0x78, 0x00, // positive elevation gain 120
            0x03, 0x00, // negative elevation gain 3
            0x90, 0x00, // instantaneous pace 144
            0xA3, 0x00, // average pace 163
            0xFA, 0x00, // total energy 250
            0xFF, 0xFF, // energy per hour not available
            0xFF, // energy per minute not available
            0x96, // heart rate 150
            0x5A, // metabolic equivalent 90
            0x08, 0x07, // elapsed time 1800
            0x58, 0x02, // remaining time 600
            0xEC, 0xFF, // force on belt -20
            0xFA, 0x00, // power output 250
        ];
        assert_eq!(TreadmillData::decode(&bytes), Ok(every_field()));
        assert_eq!(every_field().encode(), bytes);
    }

    #[test]
    fn field_limits_round_trip() {
        let data = TreadmillData {
            instantaneous_speed: Some(u16::MAX),
            total_distance: Some(Uint24::MAX),
            inclination: Some(Inclination {
                inclination: i16::MIN,
                ramp_angle: i16::MAX,
            }),
            elapsed_time: Some(u16::MAX),
            ..TreadmillData::default()
        };
        let bytes = data.encode();
        assert_eq!(
            bytes,
            [
                0x0C, 0x04, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x80, 0xFF, 0x7F, 0xFF, 0xFF
            ]
        );
        assert_eq!(TreadmillData::decode(&bytes), Ok(data));
    }

    #[test]
    fn rejects_empty_and_one_byte() {
        assert_eq!(
            TreadmillData::decode(&[]),
            Err(DecodeError::Truncated {
                expected: 2,
                actual: 0
            })
        );
        assert_eq!(
            TreadmillData::decode(&[0x00]),
            Err(DecodeError::Truncated {
                expected: 2,
                actual: 1
            })
        );
    }

    #[test]
    fn rejects_every_truncation_of_a_full_record() {
        let bytes = every_field().encode();
        for len in 0..bytes.len() {
            let result = bytes.get(..len).map(TreadmillData::decode);
            assert!(
                matches!(result, Some(Err(DecodeError::Truncated { .. }))),
                "length {len}: {result:?}"
            );
        }
    }

    #[test]
    fn ignores_octets_after_the_last_announced_field() {
        let ten_kmh = TreadmillData {
            instantaneous_speed: Some(1000),
            ..TreadmillData::default()
        };
        assert_eq!(
            TreadmillData::decode(&[0x00, 0x00, 0xE8, 0x03, 0x00]),
            Ok(ten_kmh)
        );
        let mut long = vec![0x00, 0x00, 0xE8, 0x03];
        long.resize(600, 0xFF);
        assert_eq!(TreadmillData::decode(&long), Ok(ten_kmh));
    }

    /// As a console sent it while the belt ran at 1.0 mph: 20 octets, 19 announced.
    #[test]
    fn decodes_a_record_of_a_console_that_appends_an_octet() {
        let record = [
            0x8C, 0x05, 0xA1, 0x00, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x02, 0x00, 0x7E,
            0x00, 0x44, 0x00, 0x3F, 0x00, 0x01,
        ];
        assert_eq!(
            TreadmillData::decode(&record),
            Ok(TreadmillData {
                instantaneous_speed: Some(161),
                total_distance: Uint24::try_from(29).ok(),
                inclination: Some(Inclination {
                    inclination: 0,
                    ramp_angle: 5,
                }),
                energy: Some(Energy {
                    total: 2,
                    per_hour: 126,
                    per_minute: 68,
                }),
                heart_rate: Some(0),
                elapsed_time: Some(63),
                ..TreadmillData::default()
            })
        );
    }

    #[test]
    fn rejects_reserved_flag_bits() {
        assert_eq!(
            TreadmillData::decode(&[0x01, 0x40]),
            Err(DecodeError::ReservedFlags { flags: 0x4001 })
        );
        assert_eq!(
            TreadmillData::decode(&[0xFF, 0xFF]),
            Err(DecodeError::ReservedFlags { flags: 0xFFFF })
        );
    }

    /// As a console sent it with the belt standing: 14 octets, 15 announced.
    #[test]
    fn decodes_a_record_with_one_octet_of_pace() {
        let record = [
            0x3D, 0x00, 0x13, 0x00, 0x00, 0x0A, 0x00, 0xFF, 0x7F, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let expected = TreadmillData {
            total_distance: Uint24::try_from(19).ok(),
            inclination: Some(Inclination {
                inclination: 10,
                ramp_angle: SINT16_NOT_AVAILABLE,
            }),
            elevation_gain: Some(ElevationGain {
                positive: 0,
                negative: 0,
            }),
            ..TreadmillData::default()
        };
        assert_eq!(TreadmillData::decode(&record), Ok(expected));
        // One octet more is the layout of the specification, one less is cut short.
        let mut whole = record.to_vec();
        whole.push(0x00);
        assert_eq!(
            TreadmillData::decode(&whole).map(|d| d.instantaneous_pace),
            Ok(Some(0))
        );
        assert!(TreadmillData::decode(&record[..13]).is_err());
    }

    #[test]
    fn a_record_as_long_as_the_link_allows_may_be_cut_and_is_not_guessed_at() {
        // Bits 2, 3, 5, 7, 8, 10 and speed: 21 octets with a pace of two, 20 with one.
        let mut record = vec![0xAC, 0x05];
        record.resize(20, 0x00);
        assert_eq!(
            TreadmillData::decode(&record),
            Err(DecodeError::Truncated {
                expected: 21,
                actual: 20
            })
        );
    }

    /// As a console sent it behind every record.
    #[test]
    fn a_step_counter_is_let_through_and_not_read() {
        assert_eq!(
            TreadmillData::decode(&[0x01, 0x20, 0x00, 0x00, 0x00]),
            Ok(TreadmillData::default())
        );
    }
}
