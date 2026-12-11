//! The foot pod's GATT table: the same services, characteristics, flags and values as the
//! Android server (`FootPodServer.kt`: `rscService()`, `deviceInformation()`, `readValue()`).
//!
//! BlueZ adds the Client Characteristic Configuration descriptor to every characteristic with
//! `notify` or `indicate` itself (`src/gatt-database.c`, `database_add_ccc()`), and handles its
//! reads and writes per device; so unlike the Android table this one lists no descriptor.

use super::Config;
use crate::rsc;

/// Running Speed and Cadence service, assigned number.
pub const RSC_SERVICE: u16 = rsc::SERVICE;
/// Device Information service, assigned number.
pub const DEVICE_INFORMATION: u16 = 0x180A;
/// Manufacturer Name String.
pub const MANUFACTURER_NAME: u16 = 0x2A29;
/// Model Number String.
pub const MODEL_NUMBER: u16 = 0x2A24;
/// Software Revision String.
pub const SOFTWARE_REVISION: u16 = 0x2A28;

/// RSC Feature value: Total Distance and Walking or Running Status supported (bits 1 and 2).
pub const FEATURE_VALUE: [u8; 2] = rsc::Features::FOOT_POD.encode();
/// Sensor Location value: Top of shoe.
pub const LOCATION_VALUE: [u8; 1] = [rsc::LOCATION_TOP_OF_SHOE];
/// Manufacturer Name String value.
pub const MANUFACTURER_VALUE: &str = "FennecPace";
/// Model Number String value.
pub const MODEL_VALUE: &str = "Foot pod";
/// The advertised local name.
pub const LOCAL_NAME: &str = "FennecPace";

/// A service of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    /// Running Speed and Cadence, 0x1814.
    Rsc,
    /// Device Information, 0x180A.
    DeviceInformation,
}

impl Service {
    /// Both, in the order they are registered.
    pub const ALL: [Self; 2] = [Self::Rsc, Self::DeviceInformation];

    /// Assigned number.
    #[must_use]
    pub const fn uuid16(self) -> u16 {
        match self {
            Self::Rsc => RSC_SERVICE,
            Self::DeviceInformation => DEVICE_INFORMATION,
        }
    }

    /// Its characteristics, in order.
    #[must_use]
    pub const fn characteristics(self) -> &'static [Chr] {
        match self {
            Self::Rsc => &[
                Chr::Measurement,
                Chr::Feature,
                Chr::SensorLocation,
                Chr::ControlPoint,
            ],
            Self::DeviceInformation => &[Chr::Manufacturer, Chr::Model, Chr::Software],
        }
    }
}

/// A characteristic of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Chr {
    /// RSC Measurement, 0x2A53: notify.
    Measurement,
    /// RSC Feature, 0x2A54: read.
    Feature,
    /// Sensor Location, 0x2A5D: read.
    SensorLocation,
    /// SC Control Point, 0x2A55: write, indicate.
    ControlPoint,
    /// Manufacturer Name String, 0x2A29: read.
    Manufacturer,
    /// Model Number String, 0x2A24: read.
    Model,
    /// Software Revision String, 0x2A28: read.
    Software,
}

impl Chr {
    /// Assigned number.
    #[must_use]
    pub const fn uuid16(self) -> u16 {
        match self {
            Self::Measurement => rsc::MEASUREMENT,
            Self::Feature => rsc::FEATURE,
            Self::SensorLocation => rsc::SENSOR_LOCATION,
            Self::ControlPoint => rsc::CONTROL_POINT,
            Self::Manufacturer => MANUFACTURER_NAME,
            Self::Model => MODEL_NUMBER,
            Self::Software => SOFTWARE_REVISION,
        }
    }

    /// The service it belongs to.
    #[must_use]
    pub const fn service(self) -> Service {
        match self {
            Self::Measurement | Self::Feature | Self::SensorLocation | Self::ControlPoint => {
                Service::Rsc
            }
            Self::Manufacturer | Self::Model | Self::Software => Service::DeviceInformation,
        }
    }

    /// The `Flags` property of `org.bluez.GattCharacteristic1` (doc/org.bluez.GattCharacteristic
    /// .rst). No security flag: watches add a foot pod without pairing, and RSCS 1.0 requires
    /// no security for any characteristic.
    #[must_use]
    pub const fn flags(self) -> &'static [&'static str] {
        match self {
            Self::Measurement => &["notify"],
            // Mandatory with Total Distance: Set Cumulative Value (RSCS 1.0, Table 3.1, §3.4).
            Self::ControlPoint => &["write", "indicate"],
            Self::Feature
            | Self::SensorLocation
            | Self::Manufacturer
            | Self::Model
            | Self::Software => &["read"],
        }
    }

    /// The value of a readable characteristic; `None` for the others.
    #[must_use]
    pub fn read_value(self, config: &Config) -> Option<Vec<u8>> {
        match self {
            Self::Feature => Some(FEATURE_VALUE.to_vec()),
            Self::SensorLocation => Some(LOCATION_VALUE.to_vec()),
            Self::Manufacturer => Some(MANUFACTURER_VALUE.as_bytes().to_vec()),
            Self::Model => Some(MODEL_VALUE.as_bytes().to_vec()),
            Self::Software => Some(config.software_revision.as_bytes().to_vec()),
            Self::Measurement | Self::ControlPoint => None,
        }
    }
}

/// A 16-bit assigned number as the 128-bit UUID string BlueZ takes.
#[must_use]
pub fn uuid_string(short: u16) -> String {
    format!("0000{short:04x}-0000-1000-8000-00805f9b34fb")
}

/// A 16-bit assigned number as a 128-bit UUID on the Bluetooth base UUID
/// `0000xxxx-0000-1000-8000-00805F9B34FB`.
#[must_use]
pub const fn uuid128(short: u16) -> u128 {
    0x0000_0000_0000_1000_8000_0080_5F9B_34FB | ((short as u128) << 96)
}

/// "0x2A53" for a characteristic in notes.
#[must_use]
pub fn short(chr: Chr) -> String {
    format!("0x{:04X}", chr.uuid16())
}
