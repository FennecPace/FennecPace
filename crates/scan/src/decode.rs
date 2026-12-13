//! Turning raw values into report JSON with the `fennecpace_ftms` codec, plus the Treadmill Data
//! length-against-flags check.
//!
//! Decoders never abort the run: a failure becomes a `decode_error` string next to the hex.

use fennecpace_ftms::codec::DecodeError;
use fennecpace_ftms::codec::control_point::{Request, Response, ResultCode, StopKind};
use fennecpace_ftms::codec::feature::{
    FitnessMachineFeature, MachineFeatures, TargetSettingFeatures,
};
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::codec::treadmill_data::{SINT16_NOT_AVAILABLE, TreadmillData};
use fennecpace_ftms::session::Action;
use fennecpace_ftms::uuid::{self, expand};
use serde_json::{Map, Value, json};

use crate::report::LengthCheckEntry;

const MACHINE_FEATURE_NAMES: [(MachineFeatures, &str); 17] = [
    (MachineFeatures::AVERAGE_SPEED, "average_speed"),
    (MachineFeatures::CADENCE, "cadence"),
    (MachineFeatures::TOTAL_DISTANCE, "total_distance"),
    (MachineFeatures::INCLINATION, "inclination"),
    (MachineFeatures::ELEVATION_GAIN, "elevation_gain"),
    (MachineFeatures::PACE, "pace"),
    (MachineFeatures::STEP_COUNT, "step_count"),
    (MachineFeatures::RESISTANCE_LEVEL, "resistance_level"),
    (MachineFeatures::STRIDE_COUNT, "stride_count"),
    (MachineFeatures::EXPENDED_ENERGY, "expended_energy"),
    (
        MachineFeatures::HEART_RATE_MEASUREMENT,
        "heart_rate_measurement",
    ),
    (
        MachineFeatures::METABOLIC_EQUIVALENT,
        "metabolic_equivalent",
    ),
    (MachineFeatures::ELAPSED_TIME, "elapsed_time"),
    (MachineFeatures::REMAINING_TIME, "remaining_time"),
    (MachineFeatures::POWER_MEASUREMENT, "power_measurement"),
    (
        MachineFeatures::FORCE_ON_BELT_AND_POWER_OUTPUT,
        "force_on_belt_and_power_output",
    ),
    (MachineFeatures::USER_DATA_RETENTION, "user_data_retention"),
];

const TARGET_SETTING_NAMES: [(TargetSettingFeatures, &str); 17] = [
    (TargetSettingFeatures::SPEED, "speed_target_setting"),
    (
        TargetSettingFeatures::INCLINATION,
        "inclination_target_setting",
    ),
    (
        TargetSettingFeatures::RESISTANCE,
        "resistance_target_setting",
    ),
    (TargetSettingFeatures::POWER, "power_target_setting"),
    (
        TargetSettingFeatures::HEART_RATE,
        "heart_rate_target_setting",
    ),
    (
        TargetSettingFeatures::TARGETED_EXPENDED_ENERGY,
        "targeted_expended_energy_configuration",
    ),
    (
        TargetSettingFeatures::TARGETED_STEP_NUMBER,
        "targeted_step_number_configuration",
    ),
    (
        TargetSettingFeatures::TARGETED_STRIDE_NUMBER,
        "targeted_stride_number_configuration",
    ),
    (
        TargetSettingFeatures::TARGETED_DISTANCE,
        "targeted_distance_configuration",
    ),
    (
        TargetSettingFeatures::TARGETED_TRAINING_TIME,
        "targeted_training_time_configuration",
    ),
    (
        TargetSettingFeatures::TARGETED_TIME_IN_TWO_HR_ZONES,
        "targeted_time_in_two_heart_rate_zones_configuration",
    ),
    (
        TargetSettingFeatures::TARGETED_TIME_IN_THREE_HR_ZONES,
        "targeted_time_in_three_heart_rate_zones_configuration",
    ),
    (
        TargetSettingFeatures::TARGETED_TIME_IN_FIVE_HR_ZONES,
        "targeted_time_in_five_heart_rate_zones_configuration",
    ),
    (
        TargetSettingFeatures::INDOOR_BIKE_SIMULATION,
        "indoor_bike_simulation_parameters",
    ),
    (
        TargetSettingFeatures::WHEEL_CIRCUMFERENCE,
        "wheel_circumference_configuration",
    ),
    (
        TargetSettingFeatures::SPIN_DOWN_CONTROL,
        "spin_down_control",
    ),
    (
        TargetSettingFeatures::TARGETED_CADENCE,
        "targeted_cadence_configuration",
    ),
];

fn bit_list(bits: u32, named: impl Iterator<Item = (u32, &'static str)>) -> Value {
    let list: Vec<Value> = named
        .map(|(flag, name)| {
            json!({
                "bit": flag.trailing_zeros(),
                "name": name,
                "set": bits & flag != 0,
            })
        })
        .collect();
    // Bits 17 to 31 are reserved in both fields (FTMS §4.3.1).
    let reserved: Vec<u32> = (17..32).filter(|b| bits & (1 << b) != 0).collect();
    json!({
        "raw": format!("0x{bits:08x}"),
        "bits": list,
        "reserved_bits_set": reserved,
    })
}

/// Decodes Fitness Machine Feature with every bit of both fields named.
///
/// # Errors
///
/// The codec's [`DecodeError`] for a value that is not 8 octets.
pub fn feature(bytes: &[u8]) -> Result<(FitnessMachineFeature, Value), DecodeError> {
    let f = FitnessMachineFeature::decode(bytes)?;
    let machine = f.machine.bits();
    let target = f.target_setting.bits();
    let value = json!({
        "fitness_machine_features": bit_list(
            machine,
            MACHINE_FEATURE_NAMES.iter().map(|(f, n)| (f.bits(), *n)),
        ),
        "target_setting_features": bit_list(
            target,
            TARGET_SETTING_NAMES.iter().map(|(f, n)| (f.bits(), *n)),
        ),
    });
    Ok((f, value))
}

/// Decodes Supported Speed Range.
///
/// # Errors
///
/// The codec's [`DecodeError`].
pub fn speed_range(bytes: &[u8]) -> Result<(SpeedRange, Value), DecodeError> {
    let r = SpeedRange::decode(bytes)?;
    let value = json!({
        "unit_raw": "0.01 km/h",
        "minimum_raw": r.minimum(),
        "maximum_raw": r.maximum(),
        "increment_raw": r.increment(),
        "minimum_kmh": f64::from(r.minimum()) / 100.0,
        "maximum_kmh": f64::from(r.maximum()) / 100.0,
        "increment_kmh": f64::from(r.increment()) / 100.0,
    });
    Ok((r, value))
}

/// Decodes Supported Inclination Range.
///
/// # Errors
///
/// The codec's [`DecodeError`].
pub fn inclination_range(bytes: &[u8]) -> Result<(InclinationRange, Value), DecodeError> {
    let r = InclinationRange::decode(bytes)?;
    let value = json!({
        "unit_raw": "0.1 %",
        "minimum_raw": r.minimum(),
        "maximum_raw": r.maximum(),
        "increment_raw": r.increment(),
        "minimum_percent": f64::from(r.minimum()) / 10.0,
        "maximum_percent": f64::from(r.maximum()) / 10.0,
        "increment_percent": f64::from(r.increment()) / 10.0,
    });
    Ok((r, value))
}

/// A decoded notification for the report: decoder name, value and error.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    /// Decoder used, `None` if there is none for the characteristic.
    pub decoder: Option<&'static str>,
    /// Value on success.
    pub value: Option<Value>,
    /// Error text on failure.
    pub error: Option<String>,
}

impl Decoded {
    fn from<T>(
        decoder: &'static str,
        result: Result<T, DecodeError>,
        f: impl Fn(T) -> Value,
    ) -> Self {
        match result {
            Ok(v) => Self {
                decoder: Some(decoder),
                value: Some(f(v)),
                error: None,
            },
            Err(e) => Self {
                decoder: Some(decoder),
                value: None,
                error: Some(e.to_string()),
            },
        }
    }
}

/// Decodes a notification or indication by its characteristic. Training Status and RSC
/// Measurement have no decoder in the codec yet; they are kept as hex only.
#[must_use]
pub fn notification(characteristic: u128, bytes: &[u8]) -> Decoded {
    if characteristic == expand(uuid::TREADMILL_DATA) {
        Decoded::from("treadmill_data", TreadmillData::decode(bytes), |d| {
            treadmill_data(&d)
        })
    } else if characteristic == expand(uuid::FITNESS_MACHINE_STATUS) {
        Decoded::from("fitness_machine_status", Status::decode(bytes), |s| {
            status(&s)
        })
    } else if characteristic == expand(uuid::FITNESS_MACHINE_CONTROL_POINT) {
        Decoded::from("control_point_response", Response::decode(bytes), |r| {
            json!({
                "request_op_code": format!("0x{:02x}", r.request_op_code),
                "result_code": format!("0x{:02x}", u8::from(r.result)),
                "result": result_name(r.result),
            })
        })
    } else {
        Decoded {
            decoder: None,
            value: None,
            error: None,
        }
    }
}

/// Decodes a value the app writes, by its characteristic: for the control point the request
/// and its parameter, so a log names what was sent without the caller naming request types.
/// Other characteristics have no decoder and give `decoder: None`.
///
/// Only the six requests a treadmill client uses are decoded; any other op code, an empty write
/// or a malformed parameter becomes a `decode_error` next to the hex.
#[must_use]
pub fn write(characteristic: u128, bytes: &[u8]) -> Decoded {
    if characteristic == expand(uuid::FITNESS_MACHINE_CONTROL_POINT) {
        Decoded::from("control_point_request", Request::decode(bytes), |r| {
            request(&r)
        })
    } else {
        Decoded {
            decoder: None,
            value: None,
            error: None,
        }
    }
}

/// A belt-moving control point write, read back from the GATT operation that carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeltWrite {
    /// Set Target Speed, raw (0.01 km/h).
    Speed(u16),
    /// Set Target Inclination, raw (0.1 %).
    Incline(i16),
    /// Start or Resume.
    StartOrResume,
    /// Stop or Pause; `true` for a stop, `false` for a pause.
    StopOrPause(bool),
}

impl BeltWrite {
    /// The request's name as the report and the session log spell it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Speed(_) => "set_target_speed",
            Self::Incline(_) => "set_target_inclination",
            Self::StartOrResume => "start_or_resume",
            Self::StopOrPause(true) => "stop",
            Self::StopOrPause(false) => "pause",
        }
    }

    /// The raw value it carries, if any.
    #[must_use]
    pub fn value_raw(self) -> Option<i32> {
        match self {
            Self::Speed(raw) => Some(i32::from(raw)),
            Self::Incline(raw) => Some(i32::from(raw)),
            Self::StartOrResume | Self::StopOrPause(_) => None,
        }
    }
}

/// Reads a GATT operation for an observer: `Some` when it writes a speed target, an
/// inclination target, Start or Resume, or Stop or Pause to the control point. Only looks; the operation is
/// borrowed and nothing is sent.
#[must_use]
pub fn belt_write(action: &Action) -> Option<BeltWrite> {
    let Action::Write { value, .. } = action else {
        return None;
    };
    belt_request(value)
}

/// The same for the octets of a control point write.
#[must_use]
pub fn belt_request(value: &[u8]) -> Option<BeltWrite> {
    match Request::decode(value) {
        Ok(Request::SetTargetSpeed(raw)) => Some(BeltWrite::Speed(raw)),
        Ok(Request::SetTargetInclination(raw)) => Some(BeltWrite::Incline(raw)),
        Ok(Request::StartOrResume) => Some(BeltWrite::StartOrResume),
        Ok(Request::StopOrPause(kind)) => Some(BeltWrite::StopOrPause(kind == StopKind::Stop)),
        _ => None,
    }
}

fn request(r: &Request) -> Value {
    let op_code = format!("0x{:02x}", u8::from(r.op_code()));
    match r {
        Request::RequestControl => json!({ "request": "request_control", "op_code": op_code }),
        Request::Reset => json!({ "request": "reset", "op_code": op_code }),
        Request::SetTargetSpeed(v) => json!({
            "request": "set_target_speed",
            "op_code": op_code,
            "target_speed_raw": v,
            "target_speed_kmh": f64::from(*v) / 100.0,
        }),
        Request::SetTargetInclination(v) => json!({
            "request": "set_target_inclination",
            "op_code": op_code,
            "target_inclination_raw": v,
            "target_inclination_percent": f64::from(*v) / 10.0,
        }),
        Request::StartOrResume => json!({ "request": "start_or_resume", "op_code": op_code }),
        Request::StopOrPause(kind) => json!({
            "request": "stop_or_pause",
            "op_code": op_code,
            "control_information": format!("0x{:02x}", u8::from(*kind)),
            "kind": match kind {
                StopKind::Stop => "stop",
                StopKind::Pause => "pause",
            },
        }),
    }
}

/// Stable name of a control point result code.
#[must_use]
pub fn result_name(code: ResultCode) -> &'static str {
    match code {
        ResultCode::Success => "success",
        ResultCode::OpCodeNotSupported => "op_code_not_supported",
        ResultCode::InvalidParameter => "invalid_parameter",
        ResultCode::OperationFailed => "operation_failed",
        ResultCode::ControlNotPermitted => "control_not_permitted",
        _ => "unknown",
    }
}

fn status(s: &Status) -> Value {
    match s {
        Status::Reset => json!({ "event": "reset" }),
        Status::StoppedOrPausedByUser(kind) => json!({
            "event": "stopped_or_paused_by_user",
            "control_information": format!("0x{:02x}", u8::from(*kind)),
        }),
        Status::StoppedBySafetyKey => json!({ "event": "stopped_by_safety_key" }),
        Status::StartedOrResumedByUser => json!({ "event": "started_or_resumed_by_user" }),
        Status::TargetSpeedChanged(v) => json!({
            "event": "target_speed_changed",
            "target_speed_raw": v,
            "target_speed_kmh": f64::from(*v) / 100.0,
        }),
        Status::TargetInclineChanged(v) => json!({
            "event": "target_incline_changed",
            "target_inclination_raw": v,
            "target_inclination_percent": f64::from(*v) / 10.0,
        }),
        Status::ControlPermissionLost => json!({ "event": "control_permission_lost" }),
    }
}

/// One field: raw value, scaled value, unit, and whether it is the "not available" marker.
/// `divisor` is 1, 10 or 100; dividing (not multiplying by 0.1) gives the shortest decimal.
fn field(raw: i64, divisor: f64, unit: &str, not_available: Option<i64>) -> Value {
    // The conversion is exact for every value a 24-bit or 16-bit field can hold.
    #[expect(
        clippy::cast_precision_loss,
        reason = "fields are at most 24 bits wide"
    )]
    let scaled = raw as f64 / divisor;
    json!({
        "raw": raw,
        "value": scaled,
        "unit": unit,
        "not_available": not_available.is_some_and(|n| n == raw),
    })
}

fn treadmill_data(d: &TreadmillData) -> Value {
    let na16 = Some(i64::from(SINT16_NOT_AVAILABLE));
    let mut m = Map::new();
    let mut put = |k: &str, v: Value| {
        m.insert(k.to_owned(), v);
    };
    if let Some(v) = d.instantaneous_speed {
        put("instantaneous_speed", field(v.into(), 100.0, "km/h", None));
    }
    if let Some(v) = d.average_speed {
        put("average_speed", field(v.into(), 100.0, "km/h", None));
    }
    if let Some(v) = d.total_distance {
        put("total_distance", field(v.get().into(), 1.0, "m", None));
    }
    if let Some(v) = d.inclination {
        put("inclination", field(v.inclination.into(), 10.0, "%", na16));
        put(
            "ramp_angle_setting",
            field(v.ramp_angle.into(), 10.0, "degree", na16),
        );
    }
    if let Some(v) = d.elevation_gain {
        put(
            "positive_elevation_gain",
            field(v.positive.into(), 10.0, "m", None),
        );
        put(
            "negative_elevation_gain",
            field(v.negative.into(), 10.0, "m", None),
        );
    }
    if let Some(v) = d.instantaneous_pace {
        put("instantaneous_pace", field(v.into(), 1.0, "s/500m", None));
    }
    if let Some(v) = d.average_pace {
        put("average_pace", field(v.into(), 1.0, "s/500m", None));
    }
    if let Some(v) = d.energy {
        put(
            "total_energy",
            field(v.total.into(), 1.0, "kcal", Some(0xFFFF)),
        );
        put(
            "energy_per_hour",
            field(v.per_hour.into(), 1.0, "kcal", Some(0xFFFF)),
        );
        put(
            "energy_per_minute",
            field(v.per_minute.into(), 1.0, "kcal", Some(0xFF)),
        );
    }
    if let Some(v) = d.heart_rate {
        put("heart_rate", field(v.into(), 1.0, "bpm", None));
    }
    if let Some(v) = d.metabolic_equivalent {
        put(
            "metabolic_equivalent",
            field(v.into(), 1.0, "raw octet", None),
        );
    }
    if let Some(v) = d.elapsed_time {
        put("elapsed_time", field(v.into(), 1.0, "s", None));
    }
    if let Some(v) = d.remaining_time {
        put("remaining_time", field(v.into(), 1.0, "s", None));
    }
    if let Some(v) = d.force_and_power {
        put(
            "force_on_belt",
            field(v.force_on_belt.into(), 1.0, "N", na16),
        );
        put("power_output", field(v.power_output.into(), 1.0, "W", na16));
    }
    Value::Object(m)
}

/// Treadmill Data flag bits with the octets each adds (GSS §3.258, Table 3.387), pace fields at
/// their current `uint16` width. Kept apart from the codec on purpose: this check exists to catch
/// a machine whose layout differs from the codec's.
const TREADMILL_FIELDS: [(u16, &str, usize); 13] = [
    (1 << 0, "more_data", 2),
    (1 << 1, "average_speed", 2),
    (1 << 2, "total_distance", 3),
    (1 << 3, "inclination_and_ramp_angle", 4),
    (1 << 4, "elevation_gain", 4),
    (1 << 5, "instantaneous_pace", 2),
    (1 << 6, "average_pace", 2),
    (1 << 7, "expended_energy", 5),
    (1 << 8, "heart_rate", 1),
    (1 << 9, "metabolic_equivalent", 1),
    (1 << 10, "elapsed_time", 2),
    (1 << 11, "remaining_time", 2),
    (1 << 12, "force_on_belt_and_power_output", 4),
];

const PACE_BITS: u16 = (1 << 5) | (1 << 6);
const TREADMILL_RESERVED: u16 = 0xE000;

/// Compares a Treadmill Data packet's length with what its flags announce.
#[must_use]
pub fn treadmill_length_check(bytes: &[u8]) -> LengthCheckEntry {
    let (Some(&lo), Some(&hi)) = (bytes.first(), bytes.get(1)) else {
        return LengthCheckEntry {
            flags: None,
            flag_bits_set: Vec::new(),
            expected_length: None,
            length_matches_flags: None,
            expected_length_if_pace_uint8: None,
        };
    };
    let flags = u16::from_le_bytes([lo, hi]);
    let mut names: Vec<&'static str> = TREADMILL_FIELDS
        .iter()
        .filter(|(bit, _, _)| flags & bit != 0)
        .map(|(_, name, _)| *name)
        .collect();
    if flags & TREADMILL_RESERVED != 0 {
        names.push("reserved");
    }
    let expected = (flags & TREADMILL_RESERVED == 0).then(|| {
        TREADMILL_FIELDS
            .iter()
            .fold(2usize, |len, (bit, _, width)| {
                // Bit 0 is inverted: Instantaneous Speed is present when it is clear.
                let present = if *bit == 1 {
                    flags & bit == 0
                } else {
                    flags & bit != 0
                };
                if present { len + width } else { len }
            })
    });
    let pace_fields = (flags & PACE_BITS).count_ones() as usize;
    LengthCheckEntry {
        flags: Some(format!("0x{flags:04x}")),
        flag_bits_set: names,
        expected_length: expected,
        length_matches_flags: expected.map(|e| e == bytes.len()),
        expected_length_if_pace_uint8: expected
            .filter(|_| pace_fields > 0)
            .map(|e| e - pace_fields),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn belt_writes_are_read_and_everything_else_is_not() {
        use fennecpace_ftms::session::Characteristic;
        let write = |value: Vec<u8>| belt_request(&value);
        assert_eq!(write(vec![0x02, 0xe8, 0x03]), Some(BeltWrite::Speed(1000)));
        assert_eq!(write(vec![0x03, 0xf6, 0xff]), Some(BeltWrite::Incline(-10)));
        assert_eq!(write(vec![0x07]), Some(BeltWrite::StartOrResume));
        assert_eq!(write(vec![0x08, 0x01]), Some(BeltWrite::StopOrPause(true)));
        assert_eq!(write(vec![0x08, 0x02]), Some(BeltWrite::StopOrPause(false)));
        assert_eq!(write(vec![0x00]), None, "request control moves nothing");
        assert_eq!(write(vec![0x02]), None, "a short write is not decoded");
        assert_eq!(
            belt_write(&Action::Read(Characteristic::ControlPoint)),
            None
        );
        assert_eq!(BeltWrite::Speed(1000).name(), "set_target_speed");
        assert_eq!(BeltWrite::Incline(-10).value_raw(), Some(-10));
        assert_eq!(BeltWrite::StopOrPause(true).value_raw(), None);
    }

    #[test]
    fn length_check_speed_only() {
        // Flags 0x0000: Instantaneous Speed only, 2 + 2 octets.
        let c = treadmill_length_check(&[0x00, 0x00, 0x2C, 0x01]);
        assert_eq!(c.flags.as_deref(), Some("0x0000"));
        assert_eq!(c.expected_length, Some(4));
        assert_eq!(c.length_matches_flags, Some(true));
        assert_eq!(c.expected_length_if_pace_uint8, None);
        assert!(c.flag_bits_set.is_empty());
    }

    #[test]
    fn length_check_more_data_drops_speed() {
        // More Data set and nothing else: flags only.
        let c = treadmill_length_check(&[0x01, 0x00]);
        assert_eq!(c.expected_length, Some(2));
        assert_eq!(c.length_matches_flags, Some(true));
        assert_eq!(c.flag_bits_set, vec!["more_data"]);
    }

    #[test]
    fn length_check_flags_pace_width_mismatch() {
        // Speed + instantaneous pace (bit 5) + elapsed time (bit 10): 2+2+2+2 = 8 under the
        // current supplement. A firmware with a one-octet pace sends 7.
        let flags: u16 = (1 << 5) | (1 << 10);
        let [a, b] = flags.to_le_bytes();
        let short = [a, b, 0x2C, 0x01, 0x10, 0x05, 0x00];
        let c = treadmill_length_check(&short);
        assert_eq!(c.expected_length, Some(8));
        assert_eq!(c.length_matches_flags, Some(false));
        assert_eq!(c.expected_length_if_pace_uint8, Some(7));
        let full = [a, b, 0x2C, 0x01, 0x10, 0x00, 0x05, 0x00];
        assert_eq!(
            treadmill_length_check(&full).length_matches_flags,
            Some(true)
        );
    }

    #[test]
    fn length_check_every_field() {
        // Every defined bit except More Data: flags 2, speed 2, then 2+3+4+4+2+2+5+1+1+2+2+4.
        let flags: u16 = 0x1FFE;
        let [a, b] = flags.to_le_bytes();
        let mut packet = vec![a, b];
        packet.resize(36, 0);
        let c = treadmill_length_check(&packet);
        assert_eq!(c.expected_length, Some(36));
        assert_eq!(c.length_matches_flags, Some(true));
        assert_eq!(c.expected_length_if_pace_uint8, Some(34));
        packet.push(0);
        assert_eq!(
            treadmill_length_check(&packet).length_matches_flags,
            Some(false)
        );
    }

    #[test]
    fn length_check_empty_one_octet_and_reserved() {
        for bytes in [&[][..], &[0x00][..]] {
            let c = treadmill_length_check(bytes);
            assert_eq!(c.flags, None);
            assert_eq!(c.expected_length, None);
            assert_eq!(c.length_matches_flags, None);
        }
        let c = treadmill_length_check(&[0x00, 0x80, 0x00, 0x00]);
        assert_eq!(c.flags.as_deref(), Some("0x8000"));
        assert_eq!(c.expected_length, None);
        assert_eq!(c.length_matches_flags, None);
        assert!(c.flag_bits_set.contains(&"reserved"));
    }

    #[test]
    fn length_check_agrees_with_codec_on_encoded_data() {
        let data = TreadmillData {
            instantaneous_speed: Some(300),
            instantaneous_pace: Some(600),
            average_pace: Some(610),
            elapsed_time: Some(12),
            ..TreadmillData::default()
        };
        let bytes = data.encode();
        assert_eq!(
            treadmill_length_check(&bytes).length_matches_flags,
            Some(true)
        );
    }

    #[test]
    fn treadmill_fields_scale_and_mark_not_available() {
        let data = TreadmillData {
            instantaneous_speed: Some(1234),
            inclination: Some(fennecpace_ftms::codec::treadmill_data::Inclination {
                inclination: -15,
                ramp_angle: SINT16_NOT_AVAILABLE,
            }),
            ..TreadmillData::default()
        };
        let d = notification(expand(uuid::TREADMILL_DATA), &data.encode());
        let v = d.value.unwrap_or_default();
        assert_eq!(v["instantaneous_speed"]["value"], 12.34);
        assert_eq!(v["inclination"]["value"], -1.5);
        assert_eq!(v["ramp_angle_setting"]["value"], 3276.7);
        assert_eq!(v["ramp_angle_setting"]["not_available"], true);
        assert_eq!(v["inclination"]["not_available"], false);
    }

    #[test]
    fn notification_keeps_decode_errors() {
        let d = notification(expand(uuid::TREADMILL_DATA), &[]);
        assert_eq!(d.decoder, Some("treadmill_data"));
        assert!(d.value.is_none());
        assert!(d.error.is_some());
        let none = notification(expand(uuid::RSC_MEASUREMENT), &[1, 2, 3]);
        assert_eq!(none.decoder, None);
        assert!(none.value.is_none() && none.error.is_none());
    }

    fn written(bytes: &[u8]) -> Decoded {
        write(expand(uuid::FITNESS_MACHINE_CONTROL_POINT), bytes)
    }

    #[test]
    fn write_decodes_every_request() {
        let cases: [(&[u8], &str); 6] = [
            (&[0x00], "request_control"),
            (&[0x01], "reset"),
            (&[0x02, 0xE8, 0x03], "set_target_speed"),
            (&[0x03, 0xF6, 0xFF], "set_target_inclination"),
            (&[0x07], "start_or_resume"),
            (&[0x08, 0x02], "stop_or_pause"),
        ];
        for (bytes, name) in cases {
            let d = written(bytes);
            assert_eq!(d.decoder, Some("control_point_request"));
            assert_eq!(d.error, None, "{name}");
            let v = d.value.unwrap_or_default();
            assert_eq!(v["request"], name);
            assert_eq!(v["op_code"], format!("0x{:02x}", bytes[0]));
        }
        let speed = written(&[0x02, 0xE8, 0x03]).value.unwrap_or_default();
        assert_eq!(speed["target_speed_raw"], 1000);
        assert_eq!(speed["target_speed_kmh"], 10.0);
        let incline = written(&[0x03, 0xF6, 0xFF]).value.unwrap_or_default();
        assert_eq!(incline["target_inclination_raw"], -10);
        assert_eq!(incline["target_inclination_percent"], -1.0);
        let stop = written(&[0x08, 0x01]).value.unwrap_or_default();
        assert_eq!(stop["kind"], "stop");
        assert_eq!(stop["control_information"], "0x01");
        let pause = written(&[0x08, 0x02]).value.unwrap_or_default();
        assert_eq!(pause["kind"], "pause");
    }

    #[test]
    fn write_speed_limits() {
        let max = written(&[0x02, 0xFF, 0xFF]).value.unwrap_or_default();
        assert_eq!(max["target_speed_raw"], 65_535);
        let zero = written(&[0x02, 0x00, 0x00]).value.unwrap_or_default();
        assert_eq!(zero["target_speed_raw"], 0);
        let min = written(&[0x03, 0x00, 0x80]).value.unwrap_or_default();
        assert_eq!(min["target_inclination_raw"], -32_768);
    }

    #[test]
    fn write_keeps_errors_for_empty_truncated_and_unknown() {
        let bad: [&[u8]; 8] = [
            &[],
            &[0x02],
            &[0x02, 0xE8],
            &[0x03, 0x01],
            &[0x08],
            &[0x08, 0x00],
            &[0x07, 0x00],
            &[0x05, 0x10, 0x00],
        ];
        for bytes in bad {
            let d = written(bytes);
            assert_eq!(d.decoder, Some("control_point_request"), "{bytes:02x?}");
            assert!(d.value.is_none(), "{bytes:02x?}");
            assert!(d.error.is_some(), "{bytes:02x?}");
        }
        let other = write(expand(uuid::TREADMILL_DATA), &[0x00]);
        assert_eq!(other.decoder, None);
        assert!(other.value.is_none() && other.error.is_none());
    }

    #[test]
    fn feature_names_every_bit() {
        let bytes = [0x0C, 0x14, 0x00, 0x80, 0x03, 0x00, 0x00, 0x00];
        let Ok((f, v)) = feature(&bytes) else {
            unreachable!("8 octets always decode");
        };
        assert!(f.target_setting.contains(TargetSettingFeatures::SPEED));
        let machine = &v["fitness_machine_features"];
        assert_eq!(machine["raw"], "0x8000140c");
        assert_eq!(machine["bits"].as_array().map(Vec::len), Some(17));
        assert_eq!(machine["reserved_bits_set"], json!([31]));
        assert_eq!(v["target_setting_features"]["bits"][1]["set"], true);
        assert!(feature(&bytes[..7]).is_err());
        assert!(feature(&[0; 9]).is_err());
    }

    #[test]
    fn ranges_decode_with_min_equal_max() {
        let Ok((r, v)) = speed_range(&[0x2C, 0x01, 0x2C, 0x01, 0x0A, 0x00]) else {
            unreachable!("valid range");
        };
        assert_eq!(r.minimum(), r.maximum());
        assert_eq!(v["maximum_kmh"], 3.0);
        assert!(speed_range(&[]).is_err());
        let Ok((_, v)) = inclination_range(&[0xF6, 0xFF, 0x96, 0x00, 0x05, 0x00]) else {
            unreachable!("valid range");
        };
        assert_eq!(v["minimum_percent"], -1.0);
    }
}
