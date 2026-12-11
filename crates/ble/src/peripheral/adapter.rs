//! Which BlueZ adapter the pod uses, from what `GetManagedObjects` of `org.bluez` lists. Pure:
//! the D-Bus layer reduces each adapter object to [`AdapterFacts`].

use super::PeripheralState;
use super::errors::{BLUETOOTH_OFF, CANNOT_ADVERTISE, NO_ADAPTER};

/// What the pod needs to know of one `org.bluez.Adapter1` object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterFacts {
    /// Object path, `/org/bluez/hci0`.
    pub path: String,
    /// `Adapter1.Powered`.
    pub powered: bool,
    /// The object has `org.bluez.GattManager1`.
    pub gatt: bool,
    /// The object has `org.bluez.LEAdvertisingManager1` (BlueZ adds it only for a controller
    /// with LE, and not with `ControllerMode = bredr` in `main.conf`).
    pub advertising: bool,
}

impl AdapterFacts {
    /// The adapter in notes: the last part of its path ("hci0"), never an address.
    #[must_use]
    pub fn label(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }
}

/// The adapter to use: the first (by path) that is powered and has both managers.
///
/// # Errors
///
/// The state that explains why none fits: no adapter at all, one that could but is off, or
/// none that can advertise.
pub fn choose(adapters: &[AdapterFacts]) -> Result<&AdapterFacts, PeripheralState> {
    if adapters.is_empty() {
        return Err(PeripheralState::Unavailable(NO_ADAPTER.to_owned()));
    }
    let able = |a: &&AdapterFacts| a.gatt && a.advertising;
    let mut fit: Vec<&AdapterFacts> = adapters.iter().filter(able).collect();
    fit.sort_by(|a, b| a.path.cmp(&b.path));
    if let Some(on) = fit.iter().find(|a| a.powered) {
        return Ok(on);
    }
    if fit.is_empty() {
        Err(PeripheralState::Unavailable(CANNOT_ADVERTISE.to_owned()))
    } else {
        Err(PeripheralState::Unavailable(BLUETOOTH_OFF.to_owned()))
    }
}
