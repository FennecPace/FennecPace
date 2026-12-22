//! The devices the user connected before: which one is which, its name, and what is kept of it.

use fennecpace_core::features::Feature;
use fennecpace_ftms::session::ControlState;

use super::link::Link;
use super::saved::SavedDevice;
use super::sensor::SensorId;
use super::types::{Command, DeviceId, Found, FoundKind};
use super::{App, types, view};

impl App {
    pub(super) fn save_devices(&mut self) {
        self.out
            .push(Command::SaveDevices(self.saved.list().to_vec()));
    }

    /// The scanned device a saved one is: the one with its stored id; else, for a device whose
    /// id changed (a private address that rotates), the only scanned device of its kind with
    /// exactly its name that is not saved itself. A saved device without a name is matched by
    /// id only. Two or more such scanned candidates, or another saved entry of the same kind
    /// and name that the scan did not find by id either, match none: nothing is guessed. Ids
    /// are opaque strings from the platform and are only compared, never parsed.
    pub(super) fn resolve(&self, saved: &SavedDevice) -> Option<&Found> {
        if let Some(found) = self.found.iter().find(|f| f.id == saved.id) {
            return Some(found);
        }
        if saved.name.is_empty() {
            return None;
        }
        let twin = self.saved.list().iter().any(|d| {
            d.id != saved.id
                && d.kind == saved.kind
                && d.name == saved.name
                && !self.found.iter().any(|f| f.id == d.id)
        });
        if twin {
            return None;
        }
        let mut candidates = self.found.iter().filter(|f| {
            f.kind == saved.kind
                && f.name.as_deref() == Some(saved.name.as_str())
                && self.saved.get(&f.id).is_none()
        });
        match (candidates.next(), candidates.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    }

    /// The saved entry of the device with this id: stored under it, or resolved to it.
    pub(super) fn saved_for(&self, id: &str) -> Option<&SavedDevice> {
        self.saved.get(id).or_else(|| {
            self.saved
                .list()
                .iter()
                .find(|d| self.resolve(d).is_some_and(|f| f.id == id))
        })
    }

    /// Before `id` is remembered: if it is not saved under that id but a saved entry resolves
    /// to it (see [`Self::resolve`]: its id changed, same kind, exactly the same name, and no
    /// doubt about which device it is), that entry takes the new id. When the scan offered two
    /// devices with the saved name, none was resolved and the one the user picked becomes a new
    /// entry: nothing is guessed.
    fn adopt_id(&mut self, id: &str) {
        if self.saved.get(id).is_some() {
            return;
        }
        if let Some(old) = self.saved_for(id).map(|d| d.id.clone()) {
            self.saved.replace_id(&old, id);
        }
    }

    /// The connected Bluetooth treadmill is saved, or its entry updated. Never the simulator.
    pub(super) fn remember_treadmill(&mut self) {
        let Some(DeviceId::Ble(id)) = &self.device else {
            return;
        };
        let id = id.clone();
        self.remember(&id, FoundKind::Treadmill);
    }

    /// Saves a device that is connected now, or updates its entry.
    ///
    /// The advertised name only: a placeholder such as "Heart-rate sensor" is no name and must
    /// never be matched as one. No name keeps the stored one.
    pub(super) fn remember(&mut self, id: &str, kind: FoundKind) {
        let name = self.advertised_name(id);
        self.adopt_id(id);
        if self.saved.remember(id, kind, name.as_deref(), self.now) {
            self.save_devices();
        }
    }

    /// The name the last scan saw for the device with this id.
    fn advertised_name(&self, id: &str) -> Option<String> {
        let found = self.found.iter().find(|f| f.id == id)?;
        found.name.clone()
    }

    /// The name of the device with this id: the one it advertises, else the saved one. `None`
    /// for a device that never gave one.
    pub(super) fn device_name(&self, id: &str) -> Option<String> {
        self.advertised_name(id).or_else(|| {
            self.saved_for(id)
                .map(|d| d.name.clone())
                .filter(|n| !n.is_empty())
        })
    }

    /// Whether a device of this kind has this id, in the last scan or among the saved ones.
    pub(super) fn knows(&self, id: &str, kind: FoundKind) -> bool {
        self.found.iter().any(|f| f.id == id && f.kind == kind)
            || self.saved.get(id).is_some_and(|d| d.kind == kind)
    }

    /// The sensor that just came up is saved, or its entry updated. Never the simulated one,
    /// and only when the link is really up (a late "up" of a closed link saves nothing).
    pub(super) fn remember_sensor(&mut self) {
        let Some(SensorId::Ble(id)) = self.sensor.wanted() else {
            return;
        };
        if self.sensor.status(&SensorId::Ble(id.clone())) != view::DeviceStatus::Connected {
            return;
        }
        let id = id.clone();
        self.remember(&id, FoundKind::HeartRateSensor);
    }

    /// Keeps what the connected saved treadmill reports in its entry: fresh values replace
    /// stored ones. For display only; the belt controller has its own, from this link.
    pub(super) fn learn_machine(&mut self) {
        let Some(DeviceId::Ble(id)) = &self.device else {
            return;
        };
        if !self.linked() {
            return;
        }
        let control = match self.belt.control() {
            ControlState::Granted | ControlState::Assumed => Some(true),
            ControlState::Denied(fennecpace_ftms::session::NoControl::NotConnected) => None,
            ControlState::Denied(_) => Some(false),
        };
        let machine = self.capabilities_view();
        let id = id.clone();
        if self.saved.learn_machine(&id, &machine, control) {
            self.save_devices();
        }
    }

    /// The sensors the user can connect: those the scan found, the saved ones, and the
    /// simulated one while the feature `simulated-treadmill` is on. Only a tap connects one:
    /// neither a scan nor the start of the app connects a sensor by itself.
    pub(super) fn sensor_offered(&self, id: &SensorId) -> Option<String> {
        match id {
            SensorId::Simulator => self
                .feature(Feature::SimulatedTreadmill)
                .then(|| "Simulated sensor".to_owned()),
            SensorId::Ble(key) => self.knows(key, FoundKind::HeartRateSensor).then(|| {
                self.device_name(key)
                    .unwrap_or_else(|| "Heart-rate sensor".to_owned())
            }),
        }
    }

    /// The device with this UI key, if the check may be run on it: the simulator while its
    /// feature is on, or a treadmill of the last scan. With its name.
    pub(super) fn checkable(&self, key: &str) -> Option<(DeviceId, String)> {
        if key == types::SIMULATOR_KEY {
            return self
                .feature(Feature::SimulatedTreadmill)
                .then(|| (DeviceId::Simulator, "Simulated treadmill".to_owned()));
        }
        if !self.knows(key, FoundKind::Treadmill) {
            return None;
        }
        let name = self
            .device_name(key)
            .unwrap_or_else(|| "Treadmill".to_owned());
        Some((DeviceId::Ble(key.to_owned()), name))
    }

    /// Forgets a saved device. Not while it is connected or connecting: Disconnect first.
    /// A forgotten sensor is no longer the stored one either.
    pub(super) fn forget(&mut self, id: &str) {
        let busy = (self.device.as_ref().is_some_and(|d| d.key() == id) && self.link != Link::Idle)
            || self
                .sensor
                .wanted()
                .is_some_and(|w| w.key() == id && !self.sensor.is_idle());
        let Some(key) = self.saved_for(id).map(|d| d.id.clone()) else {
            return;
        };
        if busy || !self.saved.forget(&key) {
            return;
        }
        self.save_devices();
        if self
            .settings
            .hr_sensor
            .as_deref()
            .is_some_and(|k| k == id || k == key)
        {
            self.release_sensor();
        }
    }
}
