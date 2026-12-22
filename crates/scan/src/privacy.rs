//! Removes what identifies one particular device (and so its owner) from a report before it
//! leaves the user's hands.
//!
//! Removed: the Bluetooth address and the platform id (which is or contains the address) of
//! every device, the device filter of the settings, and the values of the System ID (`0x2a23`,
//! commonly derived from the address) and Serial Number String (`0x2a25`) characteristics.
//! Error texts are scrubbed of the same strings and of everything shaped like an address
//! ([`scrub_addresses`]), and so are the advertised name and the texts the device answers a read
//! with: some devices put their address there.
//!
//! Kept: the rest of the advertised name, the model, manufacturer and firmware strings and
//! everything else, because that is what identifies the *model*.

use fennecpace_ble::trace::names_one_device;

use crate::report::{DeviceEntry, Report};
use crate::runlog::char_uuid;

/// What replaces a removed value.
pub const REDACTED: &str = "redacted";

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
        if let Some(name) = &mut d.name {
            *name = scrub_addresses(name);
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
        if let Some(text) = &mut read.text {
            let scrubbed = scrub_addresses(text);
            if scrubbed != *text {
                *text = scrubbed;
                read.raw_hex = Some(REDACTED.to_owned());
                if !removed.contains(&"bluetooth_address") {
                    removed.push("bluetooth_address");
                }
            }
        }
        let unique = char_uuid(&read.characteristic.uuid).is_some_and(names_one_device);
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
        // The platform may write the address in another case than it reports it in.
        *text = scrub_addresses(text);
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
    for subscription in &mut report.listen.subscriptions {
        if let Some(error) = &mut subscription.error {
            scrub(error);
        }
    }
    let ftms = &mut report.ftms;
    for value in [
        &mut ftms.feature,
        &mut ftms.speed_range,
        &mut ftms.inclination_range,
    ] {
        if let Some(error) = value.as_mut().and_then(|v| v.read_error.as_mut()) {
            scrub(error);
        }
    }
    if let Some(control) = &mut report.control {
        for step in &mut control.steps {
            if let Some(error) = &mut step.error {
                scrub(error);
            }
        }
        // It repeats the error of the step that ended the test.
        if let Some(reason) = &mut control.stopped_early {
            scrub(reason);
        }
    }
    for line in &mut report.classification.evidence {
        scrub(line);
    }
    for line in &mut report.link_trace {
        *line = scrub_trace(line);
        scrub(line);
    }
    removed
}

/// Text before a bare 12-digit hex address that marks it as a device id. Compared without case.
const ID_PREFIXES: [&str; 12] = [
    "dev_",
    "dev-",
    "dev/",
    "address ",
    "address=",
    "address: ",
    "addr ",
    "addr=",
    "addr: ",
    "id=",
    "id: ",
    "#",
];

/// Tail of a UUID built on the Bluetooth base UUID: such a UUID names a service or
/// characteristic, not a device, and is kept.
const BASE_UUID_TAIL: &[u8] = b"-0000-1000-8000-00805f9b34fb";

/// Replaces everything in `text` that is shaped like a Bluetooth address or a platform device
/// id with [`REDACTED`], for error texts that go into a log or report.
///
/// Scrubbed:
/// - six hex pairs joined by one separator throughout, `:`, `-` or `_`
///   (`AA:BB:CC:DD:EE:FF`, `aa-bb-cc-dd-ee-ff`, `AA_BB_CC_DD_EE_FF`), anywhere in a word,
/// - twelve bare hex digits right after a typical id prefix ([`ID_PREFIXES`], e.g. `dev_`,
///   `address `, `#`) and not followed by a letter or digit,
/// - a hyphenated UUID that is not built on the Bluetooth base UUID (a per-host device id on
///   some platforms); service and characteristic UUIDs stay.
///
/// Everything else, the device name included, stays as it is.
#[must_use]
pub fn scrub_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let rest = bytes.get(i..).unwrap_or_default();
        let boundary_before = i == 0 || bytes.get(i - 1).is_none_or(|b| !b.is_ascii_alphanumeric());
        let matched = if boundary_before {
            device_uuid_len(rest)
        } else {
            None
        }
        .or_else(|| address_len(rest))
        .or_else(|| bare_len(bytes, i));
        if let Some(len) = matched {
            out.extend_from_slice(REDACTED.as_bytes());
            i += len;
        } else {
            if let Some(&b) = bytes.get(i) {
                out.push(b);
            }
            i += 1;
        }
    }
    // Only whole ASCII runs were replaced, so the rest is still valid UTF-8.
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn is_hex(b: Option<&u8>) -> bool {
    b.is_some_and(u8::is_ascii_hexdigit)
}

/// Not a letter or digit (or the end): where an id ends.
fn ends_here(b: Option<&u8>) -> bool {
    b.is_none_or(|b| !b.is_ascii_alphanumeric())
}

/// Length of `AA:BB:CC:DD:EE:FF` (one separator throughout) at the start of `s`.
fn address_len(s: &[u8]) -> Option<usize> {
    let sep = *s.get(2)?;
    if !matches!(sep, b':' | b'-' | b'_') {
        return None;
    }
    for group in 0..6 {
        let at = group * 3;
        if !is_hex(s.get(at)) || !is_hex(s.get(at + 1)) {
            return None;
        }
        if group < 5 && s.get(at + 2) != Some(&sep) {
            return None;
        }
    }
    // A seventh hex digit would make the last group longer than a pair.
    (!is_hex(s.get(17))).then_some(17)
}

/// Length of a hyphenated UUID at the start of `s`, unless it is on the Bluetooth base UUID.
fn device_uuid_len(s: &[u8]) -> Option<usize> {
    const DASHES: [usize; 4] = [8, 13, 18, 23];
    for at in 0..36 {
        let ok = if DASHES.contains(&at) {
            s.get(at) == Some(&b'-')
        } else {
            is_hex(s.get(at))
        };
        if !ok {
            return None;
        }
    }
    if !ends_here(s.get(36)) {
        return None;
    }
    let tail = s.get(8..36)?;
    (!tail.eq_ignore_ascii_case(BASE_UUID_TAIL)).then_some(36)
}

/// Length of twelve bare hex digits at `i` that follow an id prefix.
fn bare_len(bytes: &[u8], i: usize) -> Option<usize> {
    let s = bytes.get(i..)?;
    if !(0..12).all(|k| is_hex(s.get(k))) || !ends_here(s.get(12)) {
        return None;
    }
    let before = bytes.get(..i)?;
    ID_PREFIXES
        .iter()
        .any(|p| {
            before.len() >= p.len()
                && before
                    .get(before.len() - p.len()..)
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(p.as_bytes()))
        })
        .then_some(12)
}

/// Removes the addresses from a line of the Bluetooth trace, also one inside a value the line
/// shows as hex: some devices answer a read of their name with it.
#[must_use]
pub fn scrub_trace(line: &str) -> String {
    let words: Vec<&str> = line
        .split(' ')
        .map(|word| if hides_address(word) { REDACTED } else { word })
        .collect();
    scrub_addresses(&words.join(" "))
}

/// Whether `word` is the hex of a text with an address in it. A long line is cut, so a last
/// single digit is ignored.
fn hides_address(word: &str) -> bool {
    let octets: Option<Vec<u8>> = word
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect();
    octets.is_some_and(|octets| {
        let text = String::from_utf8_lossy(&octets);
        scrub_addresses(&text) != text
    })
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
    use crate::report::{
        ControlSection, ControlStep, DecodedValue, ReadEntry, Settings, StepError, Subscription,
        Tool, UuidEntry,
    };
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
    fn an_address_in_another_case_than_the_devices_goes_too() {
        let mut report = report();
        let lower = ADDRESS.to_lowercase();
        report.errors = vec![StepError::new(
            "connect",
            format!("device {lower} went away"),
        )];
        redact(&mut report);
        assert_eq!(report.errors[0].message, "device redacted went away");
    }

    #[test]
    fn a_trace_line_loses_an_address_shown_as_hex() {
        let hex = crate::names::hex(format!("T {ADDRESS} and more").as_bytes());
        for line in [
            format!("read 0x2a00: ok: {hex}"),
            // Cut in the middle of an octet.
            format!("read 0x2a00: ok: {}", &hex[..hex.len() - 3]),
        ] {
            assert_eq!(scrub_trace(&line), "read 0x2a00: ok: redacted");
        }
        let plain = "read 0x2acc: ok, 8 octet(s): 0852000003000000";
        assert_eq!(scrub_trace(plain), plain);
        assert_eq!(scrub_trace(&format!("lost {ADDRESS}")), "lost redacted");
    }

    #[test]
    fn an_address_inside_a_name_goes_and_the_rest_of_the_name_stays() {
        let mut report = report();
        let name = format!("Treadmill {ADDRESS}");
        let hex = crate::names::hex(name.as_bytes());
        report.selected_device.as_mut().unwrap().name = Some(name.clone());
        report.scan.devices[0].name = Some(name.clone());
        report.reads = vec![
            read(0x2A00, &hex, Some(&name)),
            read(0x2A24, "4d31", Some("M1")),
        ];
        report.link_trace = vec![format!("read 0x2a00: ok, 27 octet(s): {hex}")];
        redact(&mut report);
        for device in [
            &report.scan.devices[0],
            report.selected_device.as_ref().unwrap(),
        ] {
            assert_eq!(device.name.as_deref(), Some("Treadmill redacted"));
        }
        assert_eq!(report.reads[0].text.as_deref(), Some("Treadmill redacted"));
        assert_eq!(report.reads[0].raw_hex.as_deref(), Some(REDACTED));
        assert_eq!(report.reads[1].raw_hex.as_deref(), Some("4d31"));
        assert_eq!(
            report.link_trace,
            ["read 0x2a00: ok, 27 octet(s): redacted"]
        );
    }

    #[test]
    fn errors_of_subscriptions_values_and_control_steps_are_scrubbed() {
        let mut report = report();
        let error = format!("device {ADDRESS} went away");
        let failed = || {
            Some(DecodedValue {
                raw_hex: None,
                length: None,
                decoded: None,
                decode_error: None,
                read_error: Some(error.clone()),
            })
        };
        report.ftms.feature = failed();
        report.ftms.speed_range = failed();
        report.ftms.inclination_range = failed();
        report.listen.subscriptions = vec![Subscription {
            characteristic: UuidEntry::new(expand(0x2ACD)),
            ok: false,
            error: Some(error.clone()),
        }];
        report.control = Some(ControlSection {
            consent: "typed_confirmation",
            response_timeout_ms: 5000,
            steps: vec![ControlStep {
                action: "request_control",
                sent: true,
                skipped_reason: None,
                request_hex: Some("00".to_owned()),
                target: None,
                t_sent_ms: Some(1),
                t_write_done_ms: None,
                error: Some(error.clone()),
                response: None,
                timed_out: false,
                unmatched_indications: Vec::new(),
            }],
            stopped_early: Some(format!("write failed: {error}")),
        });
        redact(&mut report);
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains(ADDRESS), "{json}");
        assert_eq!(json.matches("device redacted went away").count(), 6);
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
    fn scrub_removes_addresses_in_every_spelling() {
        let cases = [
            (
                "connect AA:BB:CC:DD:EE:FF failed",
                "connect redacted failed",
            ),
            (
                "connect aa:bb:cc:dd:ee:ff failed",
                "connect redacted failed",
            ),
            (
                "hci0/dev_AA_BB_CC_DD_EE_FF: gone",
                "hci0/dev_redacted: gone",
            ),
            ("peer aa-bb-cc-dd-ee-0f", "peer redacted"),
            (
                "BluetoothLE#BluetoothLE00:1a:7d:da:71:13-aa:bb:cc:dd:ee:ff",
                "BluetoothLE#BluetoothLEredacted-redacted",
            ),
            ("(AA:BB:CC:DD:EE:FF)", "(redacted)"),
            ("AA:BB:CC:DD:EE:FF", "redacted"),
        ];
        for (input, expected) in cases {
            assert_eq!(scrub_addresses(input), expected, "{input}");
        }
    }

    #[test]
    fn scrub_bare_hex_only_after_an_id_prefix() {
        assert_eq!(
            scrub_addresses("dev_AABBCCDDEEFF lost"),
            "dev_redacted lost"
        );
        assert_eq!(
            scrub_addresses("Address: aabbccddeeff"),
            "Address: redacted"
        );
        assert_eq!(scrub_addresses("id=AABBCCDDEEFF"), "id=redacted");
        // No prefix: twelve hex digits may be anything (a hex dump), they stay.
        assert_eq!(scrub_addresses("bytes aabbccddeeff"), "bytes aabbccddeeff");
        // Thirteen digits after a prefix are not an address.
        assert_eq!(scrub_addresses("dev_AABBCCDDEEFF0"), "dev_AABBCCDDEEFF0");
        // Eleven are not either.
        assert_eq!(scrub_addresses("dev_AABBCCDDEEF"), "dev_AABBCCDDEEF");
    }

    #[test]
    fn scrub_keeps_near_misses_and_service_uuids() {
        let kept = [
            "",
            "the link dropped",
            "AA:BB:CC:DD:EE",
            "AA:BB-CC:DD:EE:FF",
            "AA:BB:CC:DD:EE:FG",
            "AA:BB:CC:DD:EE:FFF",
            "write to 00002ad9-0000-1000-8000-00805f9b34fb failed",
            "write to 00002AD9-0000-1000-8000-00805F9B34FB failed",
            "café, naïve résumé",
        ];
        for text in kept {
            assert_eq!(scrub_addresses(text), text, "{text}");
        }
    }

    #[test]
    fn scrub_removes_a_device_uuid() {
        assert_eq!(
            scrub_addresses("peripheral 3F2504E0-4F89-11D3-9A0C-0305E82C3301 gone"),
            "peripheral redacted gone"
        );
    }

    #[test]
    fn scrub_handles_several_and_non_ascii_neighbours() {
        assert_eq!(
            scrub_addresses("é AA:BB:CC:DD:EE:FF → 11-22-33-44-55-66 ✓"),
            "é redacted → redacted ✓"
        );
        let once = scrub_addresses("dev_AA_BB_CC_DD_EE_FF");
        assert_eq!(scrub_addresses(&once), once);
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
