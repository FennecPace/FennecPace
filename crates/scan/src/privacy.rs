//! Removes what identifies one particular device (and so its owner) from a report before it
//! leaves the user's hands.
//!
//! Removed: the Bluetooth address and the platform id (which is or contains the address) of
//! every device, the device filter of the settings, and the values of the System ID (`0x2a23`,
//! commonly derived from the address) and Serial Number String (`0x2a25`) characteristics.
//! Error texts are scrubbed of the same strings.
//!
//! Kept: the advertised name, the model, manufacturer and firmware strings and everything
//! else, because that is what identifies the *model*.

use crate::report::{DeviceEntry, Report};

/// What replaces a removed value.
pub const REDACTED: &str = "redacted";

/// 16-bit UUIDs of the characteristics whose value identifies one device.
const DEVICE_UNIQUE: [&str; 2] = ["0x2a23", "0x2a25"];

/// Shortest string that is scrubbed from error texts. Shorter ids (the simulator's is a plain
/// word) would also match ordinary words.
const SCRUB_MIN: usize = 11;

/// Redacts `report` in place and returns the names of what was removed, for the report's
/// `app.redacted` list. Calling it again changes nothing more.
pub fn redact(report: &mut Report) -> Vec<&'static str> {
    let mut removed = Vec::new();
    let mut secrets: Vec<String> = Vec::new();
    let mut device = |d: &mut DeviceEntry| {
        for value in [&mut d.address, &mut d.id] {
            if value != REDACTED {
                if value.len() >= SCRUB_MIN {
                    secrets.push(value.clone());
                    // The same address with the separators some platforms use in ids.
                    secrets.push(value.replace(':', "_"));
                    secrets.push(value.replace(':', "-"));
                }
                REDACTED.clone_into(value);
            }
        }
    };
    let mut any_device = false;
    for d in &mut report.scan.devices {
        device(d);
        any_device = true;
    }
    if let Some(d) = &mut report.selected_device {
        device(d);
        any_device = true;
    }
    if any_device {
        removed.push("bluetooth_address");
        removed.push("device_id");
    }
    if let Some(filter) = &mut report.settings.device_filter {
        if filter.len() >= SCRUB_MIN {
            secrets.push(filter.clone());
        }
        REDACTED.clone_into(filter);
        removed.push("device_filter");
    }
    for read in &mut report.reads {
        let unique = read
            .characteristic
            .short
            .as_deref()
            .is_some_and(|short| DEVICE_UNIQUE.contains(&short));
        if unique && (read.raw_hex.is_some() || read.text.is_some()) {
            if read.raw_hex.is_some() {
                read.raw_hex = Some(REDACTED.to_owned());
            }
            if read.text.is_some() {
                read.text = Some(REDACTED.to_owned());
            }
            if !removed.contains(&"system_id_and_serial_number") {
                removed.push("system_id_and_serial_number");
            }
        }
    }
    // Longest first, so an id that contains the address goes as a whole.
    secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    secrets.dedup();
    let scrub = |text: &mut String| {
        for secret in &secrets {
            if text.contains(secret.as_str()) {
                *text = text.replace(secret.as_str(), REDACTED);
            }
        }
    };
    for error in &mut report.errors {
        scrub(&mut error.step);
        scrub(&mut error.message);
    }
    for read in &mut report.reads {
        if let Some(error) = &mut read.error {
            scrub(error);
        }
    }
    for line in &mut report.classification.evidence {
        scrub(line);
    }
    removed
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use fennecpace_ble::Advertisement;
    use fennecpace_ftms::uuid::expand;

    use super::*;
    use crate::report::{ReadEntry, Settings, StepError, Tool, UuidEntry};
    use crate::{RunInfo, blank_report, record_device};

    const ADDRESS: &str = "AA:BB:CC:DD:EE:FF";

    fn report() -> Report {
        let mut report = blank_report(
            RunInfo {
                tool: Tool {
                    name: "fennecpace",
                    version: "0.0.0",
                },
                simulator_profile: None,
                control: false,
                settings: Settings {
                    scan_ms: 0,
                    listen_ms: 20_000,
                    response_timeout_ms: 5000,
                    device_filter: None,
                    adapter_filter: None,
                },
            },
            "2026-01-01T00:00:00Z".to_owned(),
        );
        let device = Advertisement {
            adapter_index: 0,
            id: format!("hci0/dev_{}", ADDRESS.replace(':', "_")),
            address: ADDRESS.to_owned(),
            name: Some("Test treadmill".to_owned()),
            rssi: Some(-60),
            tx_power: None,
            services: vec![expand(0x1826)],
            manufacturer_data: Vec::new(),
            service_data: Vec::new(),
        };
        record_device(&mut report, &device, Some(23));
        report
    }

    fn read(short: u16, hex: &str, text: Option<&str>) -> ReadEntry {
        ReadEntry {
            service: "0000180a-0000-1000-8000-00805f9b34fb".to_owned(),
            characteristic: UuidEntry::new(expand(short)),
            raw_hex: Some(hex.to_owned()),
            length: Some(hex.len() / 2),
            text: text.map(str::to_owned),
            error: None,
        }
    }

    #[test]
    fn address_and_id_go_and_the_name_stays() {
        let mut report = report();
        let removed = redact(&mut report);
        assert_eq!(removed, ["bluetooth_address", "device_id"]);
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains(ADDRESS), "{json}");
        assert!(!json.contains("AA_BB_CC_DD_EE_FF"), "{json}");
        let device = report.selected_device.unwrap();
        assert_eq!(device.address, REDACTED);
        assert_eq!(device.id, REDACTED);
        assert_eq!(device.name.as_deref(), Some("Test treadmill"));
        assert_eq!(device.mtu, Some(23));
        assert_eq!(report.scan.devices[0].address, REDACTED);
    }

    #[test]
    fn serial_number_and_system_id_go_and_the_model_stays() {
        let mut report = report();
        report.reads = vec![
            read(0x2A23, "ffeeddccbbaa0000", None),
            read(0x2A25, "534e31", Some("SN1")),
            read(0x2A24, "4d31", Some("M1")),
        ];
        let removed = redact(&mut report);
        assert!(removed.contains(&"system_id_and_serial_number"));
        assert_eq!(report.reads[0].raw_hex.as_deref(), Some(REDACTED));
        assert_eq!(report.reads[0].length, Some(8), "the length is kept");
        assert_eq!(report.reads[1].text.as_deref(), Some(REDACTED));
        assert_eq!(report.reads[2].text.as_deref(), Some("M1"));
        assert_eq!(report.reads[2].raw_hex.as_deref(), Some("4d31"));
    }

    #[test]
    fn error_texts_are_scrubbed_of_the_address_in_every_spelling() {
        let mut report = report();
        report.errors = vec![
            StepError::new("connect", format!("device {ADDRESS} went away")),
            StepError::new("read", "hci0/dev_AA_BB_CC_DD_EE_FF: not connected"),
            StepError::new("listen", "aa-unrelated"),
        ];
        redact(&mut report);
        assert_eq!(report.errors[0].message, "device redacted went away");
        assert_eq!(report.errors[1].message, "redacted: not connected");
        assert_eq!(report.errors[2].message, "aa-unrelated");
    }

    #[test]
    fn a_short_id_is_replaced_but_not_scrubbed_from_texts() {
        let mut report = report();
        let device = report.selected_device.as_mut().unwrap();
        device.id = "simulator".to_owned();
        device.address = "00:00".to_owned();
        report.errors = vec![StepError::new("listen", "the simulator's link dropped")];
        redact(&mut report);
        assert_eq!(report.selected_device.unwrap().id, REDACTED);
        assert_eq!(report.errors[0].message, "the simulator's link dropped");
    }

    #[test]
    fn nothing_to_remove_and_a_second_pass_are_both_harmless() {
        let mut empty = report();
        empty.scan.devices.clear();
        empty.selected_device = None;
        assert!(redact(&mut empty).is_empty());

        let mut report = report();
        report.settings.device_filter = Some(ADDRESS.to_owned());
        let first = redact(&mut report);
        assert!(first.contains(&"device_filter"));
        let once = report.clone();
        redact(&mut report);
        assert_eq!(report, once);
    }
}
