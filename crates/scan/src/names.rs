//! Readable labels for the 16-bit UUIDs a fitness machine is likely to expose, and text helpers.
//!
//! The labels are for people and agents reading the report. Nothing in the tool depends on them:
//! every entry also carries the full UUID.

use fennecpace_ble::gatt::{UuidText, short_uuid};
use fennecpace_ftms::uuid as ftms;

// Unverified against Assigned Numbers: the labels below that are not constants of
// `fennecpace_ftms::uuid`. They only name entries in the report.
const LABELS: &[(u16, &str)] = &[
    (0x1800, "generic_access"),
    (0x1801, "generic_attribute"),
    (ftms::DEVICE_INFORMATION_SERVICE, "device_information"),
    (ftms::HEART_RATE_SERVICE, "heart_rate"),
    (0x180F, "battery"),
    (
        ftms::RUNNING_SPEED_AND_CADENCE_SERVICE,
        "running_speed_and_cadence",
    ),
    (0x1816, "cycling_speed_and_cadence"),
    (0x1818, "cycling_power"),
    (ftms::FITNESS_MACHINE_SERVICE, "fitness_machine"),
    (0x2900, "characteristic_extended_properties"),
    (0x2901, "characteristic_user_description"),
    (0x2902, "client_characteristic_configuration"),
    (0x2903, "server_characteristic_configuration"),
    (0x2904, "characteristic_presentation_format"),
    (0x2A00, "device_name"),
    (0x2A01, "appearance"),
    (0x2A04, "peripheral_preferred_connection_parameters"),
    (0x2A05, "service_changed"),
    (0x2A19, "battery_level"),
    (0x2A23, "system_id"),
    (0x2A24, "model_number_string"),
    (0x2A25, "serial_number_string"),
    (0x2A26, "firmware_revision_string"),
    (0x2A27, "hardware_revision_string"),
    (0x2A28, "software_revision_string"),
    (0x2A29, "manufacturer_name_string"),
    (0x2A2A, "ieee_regulatory_certification_data_list"),
    (ftms::HEART_RATE_MEASUREMENT, "heart_rate_measurement"),
    (0x2A38, "body_sensor_location"),
    (0x2A50, "pnp_id"),
    (ftms::RSC_MEASUREMENT, "rsc_measurement"),
    (0x2A54, "rsc_feature"),
    (0x2A55, "sc_control_point"),
    (0x2A5D, "sensor_location"),
    (ftms::FITNESS_MACHINE_FEATURE, "fitness_machine_feature"),
    (ftms::TREADMILL_DATA, "treadmill_data"),
    (0x2ACE, "cross_trainer_data"),
    (0x2ACF, "step_climber_data"),
    (0x2AD0, "stair_climber_data"),
    (0x2AD1, "rower_data"),
    (0x2AD2, "indoor_bike_data"),
    (ftms::TRAINING_STATUS, "training_status"),
    (ftms::SUPPORTED_SPEED_RANGE, "supported_speed_range"),
    (
        ftms::SUPPORTED_INCLINATION_RANGE,
        "supported_inclination_range",
    ),
    (0x2AD6, "supported_resistance_level_range"),
    (0x2AD7, "supported_heart_rate_range"),
    (0x2AD8, "supported_power_range"),
    (
        ftms::FITNESS_MACHINE_CONTROL_POINT,
        "fitness_machine_control_point",
    ),
    (ftms::FITNESS_MACHINE_STATUS, "fitness_machine_status"),
];

/// Characteristics whose value is a UTF-8 string, shown as text next to the hex.
// Unverified against the GATT Specification Supplement: these being UTF-8 strings.
const TEXT_VALUES: &[u16] = &[0x2A00, 0x2A24, 0x2A25, 0x2A26, 0x2A27, 0x2A28, 0x2A29];

/// The label of a UUID, if it is a known 16-bit one.
#[must_use]
pub fn label(uuid: u128) -> Option<&'static str> {
    let short = short_uuid(uuid)?;
    LABELS
        .iter()
        .find(|(value, _)| *value == short)
        .map(|(_, name)| *name)
}

/// The UUID as `0x1826` if it is a 16-bit one.
#[must_use]
pub fn short_text(uuid: u128) -> Option<String> {
    short_uuid(uuid).map(|s| format!("0x{s:04x}"))
}

/// The UUID in hyphenated text form.
#[must_use]
pub fn uuid_text(uuid: u128) -> String {
    UuidText(uuid).to_string()
}

/// A label for summaries: the known name, else the short or full UUID.
#[must_use]
pub fn display(uuid: u128) -> String {
    label(uuid)
        .map(str::to_owned)
        .or_else(|| short_text(uuid))
        .unwrap_or_else(|| uuid_text(uuid))
}

/// Whether the characteristic holds a UTF-8 string.
#[must_use]
pub fn is_text(uuid: u128) -> bool {
    short_uuid(uuid).is_some_and(|s| TEXT_VALUES.contains(&s))
}

/// Lower-case hex without separators. Empty input gives an empty string.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        // Writing to a String cannot fail.
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use fennecpace_ftms::uuid::expand;

    use super::*;

    #[test]
    fn hex_of_empty_and_full_range() {
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0x00, 0x0f, 0xff]), "000fff");
        let big = vec![0xAB; 4096];
        assert_eq!(hex(&big).len(), 8192);
    }

    #[test]
    fn labels_known_and_unknown() {
        assert_eq!(label(expand(0x2ACD)), Some("treadmill_data"));
        assert_eq!(label(expand(0x1234)), None);
        assert_eq!(label(u128::MAX), None);
        assert_eq!(display(expand(0x1234)), "0x1234");
        assert_eq!(display(1), "00000000-0000-0000-0000-000000000001");
    }

    #[test]
    fn text_values() {
        assert!(is_text(expand(0x2A29)));
        assert!(!is_text(expand(0x2A23)));
    }
}
