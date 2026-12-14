//! Real Bluetooth LE transport for FTMS, built on btleplug 0.13.
//!
//! - [`adapters`], [`Adapter::scan`]: list adapters and scan without a filter. Each
//!   [`Advertisement`] carries name, id, address, RSSI and advertised service UUIDs.
//!   [`Adapter::find`] scans until one known device shows up (a device saved in an earlier
//!   session: a connect needs the adapter to have seen it).
//! - [`Adapter::connect`]: connect, discover services and return a [`Connection`]: the
//!   [`BleTransport`] plus a backend-neutral [`GattTable`].
//! - [`heart_rate`]: tells treadmills from heart-rate sensors in a scan
//!   ([`Advertisement::kind`]) and sets up a sensor link ([`heart_rate::set_up`]). A sensor is a
//!   second, independent connection next to the treadmill.
//! - [`rsc`]: Running Speed and Cadence values (foot pod measurement, features, control
//!   point), encoded and decoded. Pure; the app's foot pod sends what it encodes.
//! - [`peripheral`]: the computer as a foot pod (GATT server and advertisement through BlueZ
//!   on Linux, WinRT on Windows), for the app's "Send speed to a watch" and the dev tool's `foot-pod`.
//! - [`BleTransport`] implements `fennecpace_ftms::transport::Transport`: read, write with
//!   response, subscribe (notify or indicate, whichever the characteristic has), the
//!   notification stream, and a prompt `TransportError::Disconnected` when the link drops.
//!
//! Targets Linux (BlueZ over D-Bus), Windows (WinRT) and Android (btleplug's Java side, started
//! through [`android::init`]). Needs a tokio runtime.
//!
//! **Not tested against hardware.** Everything that talks to btleplug is a thin translation
//! layer and has no tests: there is no adapter, no machine and no heart-rate sensor on the build
//! host. Two links on one adapter at the same time have not been tried either. The pure parts
//! ([`gatt`], [`att_error_code`], [`DeviceKind`]) are tested.

#[cfg(target_os = "android")]
pub mod android;
mod error;
pub mod gatt;
pub mod heart_rate;
pub mod peripheral;
pub mod rsc;
mod scan;
pub mod trace;
mod transport;

pub use error::BleError;
pub use gatt::{GattCharacteristic, GattService, GattTable, Properties};
pub use heart_rate::DeviceKind;
pub use scan::{Adapter, Advertisement, CONNECT_TIMEOUT, Connection, DISCOVERY_TIMEOUT, adapters};
pub use transport::{BleTransport, OPERATION_TIMEOUT, att_error_code, timed};
