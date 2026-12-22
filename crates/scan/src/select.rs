//! Choosing the device to inspect from the scan results.

use fennecpace_ble::Advertisement;
use fennecpace_ftms::uuid::{FITNESS_MACHINE_SERVICE, expand};

/// Result of [`select`]. Indices point into the scan results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Inspect this device.
    Chosen(usize),
    /// No `--device` given and no device advertises FTMS.
    NoFtms,
    /// No device matches `--device`.
    NotFound,
    /// More than one candidate; the user must pick one with `--device`.
    Several(Vec<usize>),
}

impl Selection {
    /// Why no device of `devices` was chosen, in words; `None` when one was. `filter` is the one
    /// [`select`] was given.
    #[must_use]
    pub fn refusal(&self, devices: &[Advertisement], filter: Option<&str>) -> Option<String> {
        match self {
            Self::Chosen(_) => None,
            Self::NoFtms => Some(
                "no device advertises the Fitness Machine Service; pick one with --device"
                    .to_owned(),
            ),
            Self::NotFound => Some(format!(
                "no device matches --device {:?}",
                filter.unwrap_or_default()
            )),
            Self::Several(list) => {
                let names: Vec<String> = list
                    .iter()
                    .filter_map(|&i| devices.get(i))
                    .map(|d| format!("{} ({})", d.name.as_deref().unwrap_or("no name"), d.address))
                    .collect();
                Some(format!(
                    "several candidates, pick one with --device: {}",
                    names.join(", ")
                ))
            }
        }
    }
}

/// Keeps one entry per address (several adapters may see the same device), the one with the
/// strongest signal; order follows first appearance.
fn dedupe(devices: &[Advertisement], candidates: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut kept: Vec<usize> = Vec::new();
    for i in candidates {
        let Some(dev) = devices.get(i) else { continue };
        let same = kept.iter().position(|&k| {
            devices
                .get(k)
                .is_some_and(|other| other.address.eq_ignore_ascii_case(&dev.address))
        });
        match same {
            None => kept.push(i),
            Some(pos) => {
                let better = devices
                    .get(kept.get(pos).copied().unwrap_or(i))
                    .is_some_and(|old| dev.rssi > old.rssi);
                if better && let Some(slot) = kept.get_mut(pos) {
                    *slot = i;
                }
            }
        }
    }
    kept
}

/// Picks the device. With `filter`, a device matches by exact id, or by address or advertised
/// name ignoring ASCII case. Without it, the only device advertising FTMS is picked.
#[must_use]
pub fn select(devices: &[Advertisement], filter: Option<&str>) -> Selection {
    let candidates: Vec<usize> = match filter {
        Some(f) => dedupe(
            devices,
            devices.iter().enumerate().filter_map(|(i, d)| {
                let hit = d.id == f
                    || d.address.eq_ignore_ascii_case(f)
                    || d.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(f));
                hit.then_some(i)
            }),
        ),
        None => dedupe(
            devices,
            devices
                .iter()
                .enumerate()
                .filter_map(|(i, d)| d.advertises(expand(FITNESS_MACHINE_SERVICE)).then_some(i)),
        ),
    };
    match candidates.as_slice() {
        [] if filter.is_some() => Selection::NotFound,
        [] => Selection::NoFtms,
        [one] => Selection::Chosen(*one),
        _ => Selection::Several(candidates),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(
        adapter: usize,
        address: &str,
        name: Option<&str>,
        ftms: bool,
        rssi: Option<i16>,
    ) -> Advertisement {
        Advertisement {
            adapter_index: adapter,
            id: format!("id-{adapter}-{address}"),
            address: address.to_owned(),
            name: name.map(str::to_owned),
            rssi,
            tx_power: None,
            services: if ftms {
                vec![expand(FITNESS_MACHINE_SERVICE)]
            } else {
                Vec::new()
            },
            manufacturer_data: Vec::new(),
            service_data: Vec::new(),
        }
    }

    #[test]
    fn empty_scan() {
        assert_eq!(select(&[], None), Selection::NoFtms);
        assert_eq!(select(&[], Some("x")), Selection::NotFound);
    }

    #[test]
    fn only_ftms_device_is_chosen() {
        let d = [
            dev(0, "A", Some("hr"), false, None),
            dev(0, "B", None, true, None),
        ];
        assert_eq!(select(&d, None), Selection::Chosen(1));
    }

    #[test]
    fn several_ftms_devices_are_listed() {
        let d = [dev(0, "A", None, true, None), dev(0, "B", None, true, None)];
        assert_eq!(select(&d, None), Selection::Several(vec![0, 1]));
    }

    #[test]
    fn same_device_on_two_adapters_counts_once_strongest_wins() {
        let d = [
            dev(0, "aa:bb", None, true, Some(-80)),
            dev(1, "AA:BB", None, true, Some(-50)),
        ];
        assert_eq!(select(&d, None), Selection::Chosen(1));
    }

    #[test]
    fn a_refusal_says_why_and_lists_the_candidates() {
        let d = [
            dev(0, "A", Some("Belt"), true, None),
            dev(0, "B", None, true, None),
        ];
        let refusal = |filter| select(&d, filter).refusal(&d, filter);
        assert_eq!(refusal(Some("belt")), None);
        assert_eq!(
            refusal(None).as_deref(),
            Some("several candidates, pick one with --device: Belt (A), no name (B)")
        );
        assert_eq!(
            refusal(Some("x")).as_deref(),
            Some("no device matches --device \"x\"")
        );
        assert_eq!(
            Selection::NoFtms.refusal(&[], None).as_deref(),
            Some("no device advertises the Fitness Machine Service; pick one with --device")
        );
    }

    #[test]
    fn filter_by_name_address_or_id() {
        let d = [
            dev(0, "A1", Some("Belt"), false, None),
            dev(0, "B2", Some("Other"), true, None),
        ];
        assert_eq!(select(&d, Some("belt")), Selection::Chosen(0));
        assert_eq!(select(&d, Some("b2")), Selection::Chosen(1));
        assert_eq!(select(&d, Some("id-0-A1")), Selection::Chosen(0));
        assert_eq!(select(&d, Some("nothing")), Selection::NotFound);
    }
}
