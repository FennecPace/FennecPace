//! A backend-neutral snapshot of a peripheral's GATT table: services, their characteristics with
//! properties, and the characteristics' descriptors.
//!
//! The types are plain data, so code that inspects a GATT table (the scan tool, tests against the
//! simulator) does not depend on btleplug. UUIDs are full 128-bit values, as in
//! `fennecpace_ftms::transport`.

use std::fmt;

use fennecpace_ftms::uuid::BASE_UUID;
// For the peripheral, whose own files may name nothing that reaches a treadmill (its tripwire test).
pub(crate) use fennecpace_ftms::uuid::expand;

/// The characteristic properties bit field (Core Specification, Vol 3, Part G, §3.3.1.1).
///
/// The bit values are the ones btleplug's `CharPropFlags` uses, which mirror the octet the
/// peripheral sends in the characteristic declaration.
// Unverified against the Core Specification: the bit positions, taken from btleplug 0.13.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Properties(u8);

impl Properties {
    /// Broadcast.
    pub const BROADCAST: Self = Self(0x01);
    /// Read.
    pub const READ: Self = Self(0x02);
    /// Write Without Response.
    pub const WRITE_WITHOUT_RESPONSE: Self = Self(0x04);
    /// Write (with response).
    pub const WRITE: Self = Self(0x08);
    /// Notify.
    pub const NOTIFY: Self = Self(0x10);
    /// Indicate.
    pub const INDICATE: Self = Self(0x20);
    /// Authenticated Signed Writes.
    pub const AUTHENTICATED_SIGNED_WRITES: Self = Self(0x40);
    /// Extended Properties.
    pub const EXTENDED_PROPERTIES: Self = Self(0x80);

    /// Every property with its stable lower-case name, in bit order.
    pub const NAMED: [(Self, &'static str); 8] = [
        (Self::BROADCAST, "broadcast"),
        (Self::READ, "read"),
        (Self::WRITE_WITHOUT_RESPONSE, "write_without_response"),
        (Self::WRITE, "write"),
        (Self::NOTIFY, "notify"),
        (Self::INDICATE, "indicate"),
        (
            Self::AUTHENTICATED_SIGNED_WRITES,
            "authenticated_signed_writes",
        ),
        (Self::EXTENDED_PROPERTIES, "extended_properties"),
    ];

    /// Wraps a raw properties octet. Every bit pattern is valid.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// The raw octet.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether every bit of `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Both sets of bits.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The names of the set properties, in bit order.
    #[must_use]
    pub fn names(self) -> Vec<&'static str> {
        Self::NAMED
            .iter()
            .filter(|(flag, _)| self.contains(*flag))
            .map(|(_, name)| *name)
            .collect()
    }
}

/// One characteristic of a service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GattCharacteristic {
    /// Full 128-bit UUID.
    pub uuid: u128,
    /// Declared properties.
    pub properties: Properties,
    /// UUIDs of the characteristic's descriptors, in discovery order.
    pub descriptors: Vec<u128>,
}

/// One service and its characteristics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GattService {
    /// Full 128-bit UUID.
    pub uuid: u128,
    /// Primary (`true`) or secondary service.
    pub primary: bool,
    /// Characteristics in discovery order.
    pub characteristics: Vec<GattCharacteristic>,
}

/// The services a connected peripheral exposes, as found by service discovery.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GattTable {
    /// Services in discovery order.
    pub services: Vec<GattService>,
}

impl GattTable {
    /// Whether a service with this UUID exists.
    #[must_use]
    pub fn has_service(&self, uuid: u128) -> bool {
        self.services.iter().any(|s| s.uuid == uuid)
    }

    /// The first characteristic with this UUID and the service it belongs to.
    #[must_use]
    pub fn characteristic(&self, uuid: u128) -> Option<(&GattService, &GattCharacteristic)> {
        self.services.iter().find_map(|service| {
            service
                .characteristics
                .iter()
                .find(|c| c.uuid == uuid)
                .map(|c| (service, c))
        })
    }

    /// Every characteristic with its service, in table order.
    pub fn characteristics(&self) -> impl Iterator<Item = (&GattService, &GattCharacteristic)> {
        self.services
            .iter()
            .flat_map(|s| s.characteristics.iter().map(move |c| (s, c)))
    }
}

/// A 128-bit UUID in its usual text form, lower case with hyphens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UuidText(pub u128);

impl fmt::Display for UuidText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        uuid::Uuid::from_u128(self.0).hyphenated().fmt(f)
    }
}

/// The 16-bit assigned number if the UUID lies on the Bluetooth base UUID, else `None`.
///
/// 32-bit assigned numbers (bits 112 to 127 set) are not 16-bit ones and give `None`.
#[must_use]
pub const fn short_uuid(uuid: u128) -> Option<u16> {
    const SHORT_MASK: u128 = 0xFFFF_FFFF << 96;
    if uuid & !SHORT_MASK == BASE_UUID && uuid >> 112 == 0 {
        // Bits 96 to 111 hold the 16-bit value; the shift leaves exactly 16 bits.
        Some(((uuid >> 96) & 0xFFFF) as u16)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use fennecpace_ftms::uuid::{FITNESS_MACHINE_SERVICE, TREADMILL_DATA, expand};

    use super::*;

    #[test]
    fn property_names_follow_bit_order() {
        let p = Properties::NOTIFY.union(Properties::READ);
        assert_eq!(p.names(), vec!["read", "notify"]);
        assert_eq!(Properties::default().names(), Vec::<&str>::new());
        assert_eq!(Properties::from_bits(0xFF).names().len(), 8);
    }

    #[test]
    fn uuid_text_is_lower_case_hyphenated() {
        assert_eq!(
            UuidText(expand(FITNESS_MACHINE_SERVICE)).to_string(),
            "00001826-0000-1000-8000-00805f9b34fb"
        );
        assert_eq!(
            UuidText(u128::MAX).to_string(),
            "ffffffff-ffff-ffff-ffff-ffffffffffff"
        );
    }

    #[test]
    fn short_uuid_only_on_base() {
        assert_eq!(short_uuid(expand(TREADMILL_DATA)), Some(0x2ACD));
        assert_eq!(short_uuid(expand(0)), Some(0));
        assert_eq!(short_uuid(expand(u16::MAX)), Some(0xFFFF));
        // A 32-bit assigned number is not a 16-bit one.
        assert_eq!(short_uuid(BASE_UUID | (1 << 112)), None);
        assert_eq!(short_uuid(0), None);
        assert_eq!(short_uuid(u128::MAX), None);
    }

    #[test]
    fn finds_characteristic_and_service() {
        let table = GattTable {
            services: vec![GattService {
                uuid: expand(FITNESS_MACHINE_SERVICE),
                primary: true,
                characteristics: vec![GattCharacteristic {
                    uuid: expand(TREADMILL_DATA),
                    properties: Properties::NOTIFY,
                    descriptors: vec![expand(0x2902)],
                }],
            }],
        };
        assert!(table.has_service(expand(FITNESS_MACHINE_SERVICE)));
        assert!(!table.has_service(expand(0x180D)));
        let found = table.characteristic(expand(TREADMILL_DATA));
        assert!(found.is_some_and(|(s, _)| s.uuid == expand(FITNESS_MACHINE_SERVICE)));
        assert!(table.characteristic(expand(0x2ACC)).is_none());
        assert_eq!(table.characteristics().count(), 1);
        assert_eq!(GattTable::default().characteristics().count(), 0);
    }
}
