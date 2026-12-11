//! The D-Bus objects without a bus: method calls handed straight to the crossroads, answers
//! collected.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::collections::HashMap;

use dbus::arg::{PropMap, RefArg, Variant, prop_cast};
use dbus::{Message, Path};

use super::{
    ADVERTISEMENT, Event, GATT_CHARACTERISTIC, GATT_SERVICE, Options, Paths, Shared, adapters,
    bluez_event, changed_value, objects_of,
};
use crate::peripheral::server::{Effect, Server, WriteKind};
use crate::peripheral::table::{Chr, Service, uuid_string};
use crate::peripheral::{Config, PeripheralState, Signal};

const WATCH: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01";

struct Rig {
    shared: std::sync::Arc<Shared>,
    events: tokio::sync::mpsc::UnboundedReceiver<Event>,
    cr: dbus_crossroads::Crossroads,
    paths: Paths,
}

fn rig() -> Rig {
    let (events_tx, events) = tokio::sync::mpsc::unbounded_channel();
    let shared = std::sync::Arc::new(Shared {
        server: std::sync::Mutex::new(Server::new(Config {
            software_revision: "9.9.9".to_owned(),
        })),
        events: events_tx,
    });
    shared.server().begin();
    let paths = Paths::of(3);
    let cr = objects_of(&shared, &paths);
    Rig {
        shared,
        events,
        cr,
        paths,
    }
}

impl Rig {
    /// Calls `member` and returns the single answer.
    fn call(
        &mut self,
        path: &Path<'static>,
        interface: &str,
        member: &str,
        args: Message,
    ) -> Message {
        // The arguments as they are, copied from `args`.
        let mut message = Message::new_method_call("io.fennecpace.test", path, interface, member)
            .expect("valid call");
        message.append_all(Raw(args));
        message.set_serial(7);
        let out = RefCell::new(Vec::new());
        self.cr
            .handle_message(message, &out)
            .expect("a method call");
        let mut out = out.into_inner();
        assert_eq!(out.len(), 1, "one answer");
        out.remove(0)
    }

    fn chr(&self, chr: Chr) -> Path<'static> {
        self.paths.characteristic(chr)
    }
}

/// Arguments copied from another message.
struct Raw(Message);

impl dbus::arg::AppendAll for Raw {
    fn append(&self, ia: &mut dbus::arg::IterAppend) {
        let mut it = self.0.iter_init();
        while let Some(value) = it.get_refarg() {
            value.append(ia);
            it.next();
        }
    }
}

fn args() -> Message {
    Message::new_signal("/", "io.fennecpace.Args", "Args").expect("valid")
}

fn options(device: &str, offset: u16) -> PropMap {
    let mut map = PropMap::new();
    map.insert(
        "device".to_owned(),
        Variant(Box::new(Path::from(device.to_owned())) as Box<dyn RefArg>),
    );
    map.insert("offset".to_owned(), Variant(Box::new(offset)));
    map.insert("mtu".to_owned(), Variant(Box::new(185_u16)));
    map.insert("link".to_owned(), Variant(Box::new("LE".to_owned())));
    map
}

fn error_of(answer: &Message) -> Option<(String, String)> {
    let mut answer = answer.duplicate().expect("copy");
    answer.as_result().err().map(|e| {
        (
            e.name().unwrap_or_default().to_owned(),
            e.message().unwrap_or_default().to_owned(),
        )
    })
}

type Objects = HashMap<Path<'static>, HashMap<String, PropMap>>;

#[test]
fn the_application_lists_two_services_and_seven_characteristics() {
    let mut rig = rig();
    let app = rig.paths.app.clone();
    let answer = rig.call(
        &app,
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        args(),
    );
    let (objects,): (Objects,) = answer.read_all().expect("objects");
    let services: Vec<_> = objects
        .iter()
        .filter(|(_, i)| i.contains_key(GATT_SERVICE))
        .collect();
    let characteristics: Vec<_> = objects
        .iter()
        .filter(|(_, i)| i.contains_key(GATT_CHARACTERISTIC))
        .collect();
    assert_eq!(services.len(), 2);
    assert_eq!(characteristics.len(), 7);
    assert!(
        !objects.keys().any(|p| *p == rig.paths.advertisement),
        "the advertisement is not part of the application"
    );
    for s in Service::ALL {
        let props = &objects[&rig.paths.service(s)][GATT_SERVICE];
        assert_eq!(
            prop_cast::<String>(props, "UUID"),
            Some(&uuid_string(s.uuid16()))
        );
        assert_eq!(prop_cast::<bool>(props, "Primary"), Some(&true));
        for c in s.characteristics() {
            let props = &objects[&rig.paths.characteristic(*c)][GATT_CHARACTERISTIC];
            assert_eq!(
                prop_cast::<String>(props, "UUID"),
                Some(&uuid_string(c.uuid16()))
            );
            assert_eq!(
                prop_cast::<Path<'static>>(props, "Service"),
                Some(&rig.paths.service(s))
            );
            let flags: Vec<String> = c.flags().iter().map(|f| (*f).to_owned()).collect();
            assert_eq!(prop_cast::<Vec<String>>(props, "Flags"), Some(&flags));
            assert_eq!(prop_cast::<bool>(props, "Notifying"), Some(&false));
        }
    }
}

#[test]
fn the_advertisement_is_connectable_with_the_service_and_the_name() {
    let mut rig = rig();
    let path = rig.paths.advertisement.clone();
    let answer = rig.call(
        &path,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        args().append1(ADVERTISEMENT),
    );
    let (props,): (PropMap,) = answer.read_all().expect("properties");
    assert_eq!(
        prop_cast::<String>(&props, "Type"),
        Some(&"peripheral".to_owned())
    );
    assert_eq!(
        prop_cast::<Vec<String>>(&props, "ServiceUUIDs"),
        Some(&vec!["00001814-0000-1000-8000-00805f9b34fb".to_owned()])
    );
    assert_eq!(
        prop_cast::<String>(&props, "LocalName"),
        Some(&"FennecPace".to_owned())
    );
    assert_eq!(prop_cast::<bool>(&props, "Discoverable"), Some(&true));
    assert!(!props.contains_key("Appearance"));
    assert!(!props.contains_key("Includes"));
    // Release reaches the worker.
    let answer = rig.call(&path, ADVERTISEMENT, "Release", args());
    assert!(error_of(&answer).is_none());
    assert_eq!(rig.events.try_recv().ok(), Some(Event::Released));
}

#[test]
fn reads_answer_values_and_errors() {
    let mut rig = rig();
    let feature = rig.chr(Chr::Feature);
    let answer = rig.call(
        &feature,
        GATT_CHARACTERISTIC,
        "ReadValue",
        args().append1(options(WATCH, 0)),
    );
    let (value,): (Vec<u8>,) = answer.read_all().expect("value");
    assert_eq!(value, [0x06, 0x00]);
    let software = rig.chr(Chr::Software);
    let answer = rig.call(
        &software,
        GATT_CHARACTERISTIC,
        "ReadValue",
        args().append1(options(WATCH, 2)),
    );
    let (value,): (Vec<u8>,) = answer.read_all().expect("value");
    assert_eq!(value, b"9.9");
    let answer = rig.call(
        &feature,
        GATT_CHARACTERISTIC,
        "ReadValue",
        args().append1(options(WATCH, 3)),
    );
    assert_eq!(
        error_of(&answer).map(|e| e.0),
        Some("org.bluez.Error.InvalidOffset".to_owned())
    );
    assert_eq!(rig.events.try_recv().ok(), Some(Event::Wake));
    let effects = rig.shared.server().take();
    assert!(effects.contains(&Effect::Signal(Signal::State(PeripheralState::Connected))));
}

#[test]
fn a_control_point_write_needs_indications_then_is_indicated() {
    let mut rig = rig();
    let point = rig.chr(Chr::ControlPoint);
    let set = vec![0x01_u8, 0, 0, 0, 0];
    let answer = rig.call(
        &point,
        GATT_CHARACTERISTIC,
        "WriteValue",
        args().append2(set.clone(), options(WATCH, 0)),
    );
    assert_eq!(
        error_of(&answer),
        Some(("org.bluez.Error.Failed".to_owned(), "0x81".to_owned()))
    );
    let answer = rig.call(&point, GATT_CHARACTERISTIC, "StartNotify", args());
    assert!(error_of(&answer).is_none());
    let answer = rig.call(
        &point,
        GATT_CHARACTERISTIC,
        "WriteValue",
        args().append2(set.clone(), options(WATCH, 0)),
    );
    assert!(error_of(&answer).is_none());
    let effects = rig.shared.server().take();
    assert!(effects.contains(&Effect::Indicate {
        device: WATCH.to_owned(),
        value: vec![0x10, 0x01, 0x01],
    }));
    let answer = rig.call(
        &point,
        GATT_CHARACTERISTIC,
        "WriteValue",
        args().append2(set.clone(), options(WATCH, 0)),
    );
    assert_eq!(
        error_of(&answer),
        Some(("org.bluez.Error.Failed".to_owned(), "0x80".to_owned()))
    );
    let answer = rig.call(&point, GATT_CHARACTERISTIC, "Confirm", args());
    assert!(error_of(&answer).is_none());
    let answer = rig.call(
        &point,
        GATT_CHARACTERISTIC,
        "WriteValue",
        args().append2(set, options(WATCH, 0)),
    );
    assert!(error_of(&answer).is_none());
}

#[test]
fn writes_elsewhere_are_not_permitted() {
    let mut rig = rig();
    let feature = rig.chr(Chr::Feature);
    let answer = rig.call(
        &feature,
        GATT_CHARACTERISTIC,
        "WriteValue",
        args().append2(vec![1_u8], options(WATCH, 0)),
    );
    assert_eq!(
        error_of(&answer).map(|e| e.0),
        Some("org.bluez.Error.NotPermitted".to_owned())
    );
    let answer = rig.call(&feature, GATT_CHARACTERISTIC, "StartNotify", args());
    assert_eq!(
        error_of(&answer).map(|e| e.0),
        Some("org.bluez.Error.NotSupported".to_owned())
    );
}

#[test]
fn start_notify_shows_in_notifying() {
    let mut rig = rig();
    let measurement = rig.chr(Chr::Measurement);
    let answer = rig.call(&measurement, GATT_CHARACTERISTIC, "StartNotify", args());
    assert!(error_of(&answer).is_none());
    let answer = rig.call(
        &measurement,
        "org.freedesktop.DBus.Properties",
        "Get",
        args().append2(GATT_CHARACTERISTIC, "Notifying"),
    );
    let (value,): (Variant<bool>,) = answer.read_all().expect("bool");
    assert!(value.0);
}

#[test]
fn options_are_read_with_defaults() {
    let parsed = Options::parse(&options(WATCH, 4));
    assert_eq!(parsed.device.as_deref(), Some(WATCH));
    assert_eq!(parsed.offset, 4);
    assert_eq!(parsed.mtu, Some(185));
    assert_eq!(parsed.kind, WriteKind::Request);
    assert!(!parsed.prepared);
    let empty = Options::parse(&PropMap::new());
    assert_eq!(empty.device, None);
    assert_eq!(empty.offset, 0);
    let mut map = PropMap::new();
    map.insert("type".to_owned(), Variant(Box::new("reliable".to_owned())));
    map.insert("prepare-authorize".to_owned(), Variant(Box::new(true)));
    // A mistyped offset counts as none.
    map.insert("offset".to_owned(), Variant(Box::new("7".to_owned())));
    let odd = Options::parse(&map);
    assert_eq!(odd.kind, WriteKind::Reliable);
    assert!(odd.prepared);
    assert_eq!(odd.offset, 0);
    let mut map = PropMap::new();
    map.insert("type".to_owned(), Variant(Box::new("command".to_owned())));
    assert_eq!(Options::parse(&map).kind, WriteKind::Command);
}

#[test]
fn bluez_signals_become_events() {
    let adapter = "/org/bluez/hci0";
    let mut powered = PropMap::new();
    powered.insert("Powered".to_owned(), Variant(Box::new(false)));
    assert_eq!(
        bluez_event(adapter, adapter, "org.bluez.Adapter1", &powered),
        Some(Event::Powered(false))
    );
    let mut connected = PropMap::new();
    connected.insert("Connected".to_owned(), Variant(Box::new(true)));
    assert_eq!(
        bluez_event(adapter, WATCH, "org.bluez.Device1", &connected),
        Some(Event::Device(WATCH.to_owned(), true))
    );
    // Another adapter whose name starts the same, another interface, another property.
    assert_eq!(
        bluez_event(
            adapter,
            "/org/bluez/hci01/dev_1",
            "org.bluez.Device1",
            &connected
        ),
        None
    );
    assert_eq!(
        bluez_event(adapter, WATCH, "org.bluez.MediaControl1", &connected),
        None
    );
    assert_eq!(
        bluez_event(adapter, adapter, "org.bluez.Adapter1", &connected),
        None
    );
}

#[test]
fn adapters_are_read_from_the_object_list() {
    let mut objects: Objects = HashMap::new();
    let mut powered = PropMap::new();
    powered.insert("Powered".to_owned(), Variant(Box::new(true)));
    objects.insert(
        Path::from("/org/bluez/hci1"),
        HashMap::from([
            ("org.bluez.Adapter1".to_owned(), powered),
            ("org.bluez.GattManager1".to_owned(), PropMap::new()),
        ]),
    );
    objects.insert(
        Path::from("/org/bluez/hci0"),
        HashMap::from([
            ("org.bluez.Adapter1".to_owned(), PropMap::new()),
            ("org.bluez.GattManager1".to_owned(), PropMap::new()),
            ("org.bluez.LEAdvertisingManager1".to_owned(), PropMap::new()),
        ]),
    );
    objects.insert(
        Path::from(WATCH),
        HashMap::from([("org.bluez.Device1".to_owned(), PropMap::new())]),
    );
    let list = adapters(&objects);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].path, "/org/bluez/hci0");
    assert!(!list[0].powered && list[0].gatt && list[0].advertising);
    assert!(list[1].powered && list[1].gatt && !list[1].advertising);
}

#[test]
fn a_notification_is_a_change_of_value() {
    let path = Path::from("/io/fennecpace/foot_pod/app1/service0/char0");
    let message = changed_value(&path, vec![2, 0, 0, 0]);
    assert_eq!(message.path(), Some(path.clone()));
    assert_eq!(
        message.interface().map(|i| i.to_string()),
        Some("org.freedesktop.DBus.Properties".to_owned())
    );
    assert_eq!(
        message.member().map(|m| m.to_string()),
        Some("PropertiesChanged".to_owned())
    );
    let (interface, changed, invalidated): (String, PropMap, Vec<String>) =
        message.read3().expect("arguments");
    assert_eq!(interface, GATT_CHARACTERISTIC);
    assert_eq!(
        prop_cast::<Vec<u8>>(&changed, "Value"),
        Some(&vec![2, 0, 0, 0])
    );
    assert!(invalidated.is_empty());
}

#[test]
fn every_start_has_its_own_paths() {
    let one = Paths::of(1);
    let two = Paths::of(2);
    assert_ne!(one.app, two.app);
    assert!(!one.advertisement.starts_with(&*one.app));
    assert_eq!(
        one.characteristic(Chr::ControlPoint).to_string(),
        "/io/fennecpace/foot_pod/app1/service0/char3"
    );
    assert_eq!(
        one.characteristic(Chr::Software).to_string(),
        "/io/fennecpace/foot_pod/app1/service1/char2"
    );
}
