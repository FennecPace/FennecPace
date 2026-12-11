//! The foot pod on Linux: the objects on the system bus that BlueZ calls, and the worker that
//! registers them. A thin layer: every decision is made in [`super::server`].
//!
//! # What is registered
//!
//! - A GATT application (doc/org.bluez.GattManager.rst): `org.freedesktop.DBus.ObjectManager`
//!   at its root ("the standard DBus.ObjectManager interface must be available on the root
//!   service path"), one object per service (`org.bluez.GattService1`: `UUID`, `Primary`) and
//!   per characteristic (`org.bluez.GattCharacteristic1`: `UUID`, `Service`, `Flags`,
//!   `Notifying`; `ReadValue`, `WriteValue`, `StartNotify`, `StopNotify`, `Confirm`), each
//!   with `org.freedesktop.DBus.Properties`. No descriptor objects: BlueZ adds the client
//!   configuration descriptors itself (`src/gatt-database.c`, `database_add_ccc()`).
//!   Registered with `GattManager1.RegisterApplication(root, {})` on the adapter.
//! - An advertisement (doc/org.bluez.LEAdvertisement.rst), `org.bluez.LEAdvertisement1`:
//!   `Type` "peripheral" (connectable: `src/advertising.c`, `get_adv_flags()` sets
//!   `MGMT_ADV_FLAG_CONNECTABLE` for it), `ServiceUUIDs` [0x1814], `LocalName` "FennecPace",
//!   `Discoverable` true (general discoverable flag, as Android sets for a connectable
//!   advertisement; older BlueZ ignores the property), no `Appearance`, no `Includes`; method
//!   `Release`. Registered with `LEAdvertisingManager1.RegisterAdvertisement(path, {})`.
//!
//! # Order and threads
//!
//! Its own thread with a current-thread tokio runtime: the system bus connection
//! (`dbus-tokio`) is served on it, the method handlers run on it, and the worker awaits its
//! calls on it. The registering calls are awaited, never blocking: BlueZ calls back into the
//! application (`GetManagedObjects`, property reads) before it answers `RegisterApplication`,
//! so a blocking call would wait for itself.
//!
//! A notification is a `PropertiesChanged` signal of the characteristic's `Value`
//! (doc/org.bluez.GattCharacteristic.rst, property `Value`); BlueZ sends it to every device
//! whose configuration descriptor enables it (`src/gatt-database.c`,
//! `send_notification_to_devices()`), as a notification or an indication by the
//! characteristic's flags, and calls `Confirm` when an indication is confirmed.
//!
//! # What BlueZ gives less of than Android
//!
//! `StartNotify` and `StopNotify` come once per characteristic (for the first subscriber and
//! after the last one left), without a device; a control point answer is indicated to every
//! device that enabled indications, not only to the one that wrote. Connections show as
//! `org.bluez.Device1.Connected` of any device of the adapter.
//!
//! # Ending
//!
//! A stop unregisters the advertisement and then the application. If the program ends
//! without, BlueZ unregisters both when the connection leaves the bus (GattManager doc: "if
//! the application disconnects from the bus, all of its registered services will be
//! automatically unregistered"; `src/advertising.c`, `client_disconnect_cb()`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dbus::arg::{PropMap, RefArg, Variant, prop_cast};
use dbus::channel::{MatchingReceiver as _, Sender as _};
use dbus::message::{MatchRule, SignalArgs as _};
use dbus::nonblock::stdintf::org_freedesktop_dbus::{
    ObjectManager as _, ObjectManagerInterfacesRemoved, PropertiesPropertiesChanged,
};
use dbus::nonblock::{MsgMatch, Proxy, SyncConnection};
use dbus::{Message, MethodErr, Path};
use dbus_crossroads::{Crossroads, IfaceToken};
use tokio::sync::mpsc;

use super::adapter::{self, AdapterFacts};
use super::errors::{self, Step};
use super::handle::Command;
use super::server::{ANY_DEVICE, Effect, Request, Server, WriteKind};
use super::table::{Chr, LOCAL_NAME, RSC_SERVICE, Service, uuid_string};
use super::{Config, PeripheralState, Report};

/// BlueZ's bus name.
const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const GATT_MANAGER: &str = "org.bluez.GattManager1";
const ADVERTISING_MANAGER: &str = "org.bluez.LEAdvertisingManager1";
const GATT_SERVICE: &str = "org.bluez.GattService1";
const GATT_CHARACTERISTIC: &str = "org.bluez.GattCharacteristic1";
const ADVERTISEMENT: &str = "org.bluez.LEAdvertisement1";

/// Longest wait for an answer of BlueZ.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Root of the pod's objects; one subtree per start.
const ROOT: &str = "/io/fennecpace/foot_pod";

// --- the worker ----------------------------------------------------------------------------

/// What reaches the worker from the bus and from the method handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    /// A handler changed the server: take its effects.
    Wake,
    /// BlueZ withdrew the advertisement.
    Released,
    /// `org.bluez` left the bus.
    BluezGone,
    /// The adapter's `Powered`.
    Powered(bool),
    /// The adapter object went away.
    AdapterRemoved,
    /// A device of the adapter connected (`true`) or disconnected.
    Device(String, bool),
}

/// What the handlers and the worker share.
struct Shared {
    server: Mutex<Server>,
    events: mpsc::UnboundedSender<Event>,
}

impl Shared {
    fn server(&self) -> MutexGuard<'_, Server> {
        self.server.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let _ = self.events.send(Event::Wake);
    }
}

/// The pod's life on its thread: set up, serve, unregister. See [`super::handle`].
pub(super) async fn run(
    config: Config,
    generation: u64,
    report: &Report,
    mut commands: mpsc::UnboundedReceiver<Command>,
) {
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared {
        server: Mutex::new(Server::new(config)),
        events: events_tx,
    });
    shared.server().begin();
    let end = match Session::open(&shared, generation).await {
        Err(state) => state,
        Ok(mut session) => {
            let (end, reachable) = session
                .serve(&shared, report, &mut commands, &mut events)
                .await;
            if reachable {
                session.close(&shared).await;
            }
            session.resource.abort();
            end
        }
    };
    let mut server = shared.server();
    server.end(end);
    for effect in server.take() {
        if let Effect::Signal(signal) = effect {
            report(signal);
        }
    }
}

/// The object paths of one start.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Paths {
    app: Path<'static>,
    advertisement: Path<'static>,
}

impl Paths {
    fn of(generation: u64) -> Self {
        Self {
            app: Path::from(format!("{ROOT}/app{generation}")),
            advertisement: Path::from(format!("{ROOT}/advertisement{generation}")),
        }
    }

    fn service(&self, service: Service) -> Path<'static> {
        let index = Service::ALL
            .iter()
            .position(|s| *s == service)
            .unwrap_or_default();
        Path::from(format!("{}/service{index}", self.app))
    }

    fn characteristic(&self, chr: Chr) -> Path<'static> {
        let service = chr.service();
        let index = service
            .characteristics()
            .iter()
            .position(|c| *c == chr)
            .unwrap_or_default();
        Path::from(format!("{}/char{index}", self.service(service)))
    }
}

/// A registered pod on the bus.
struct Session {
    conn: Arc<SyncConnection>,
    resource: tokio::task::JoinHandle<dbus_tokio::connection::IOResourceError>,
    adapter: Path<'static>,
    paths: Paths,
    application: bool,
    advertisement: bool,
    _matches: Vec<MsgMatch>,
}

/// The name of a D-Bus error, "unknown" without one.
fn name(error: &dbus::Error) -> &str {
    error.name().unwrap_or("unknown")
}

impl Session {
    /// Connects, picks the adapter, watches it, registers the objects and advertises.
    async fn open(shared: &Arc<Shared>, generation: u64) -> Result<Self, PeripheralState> {
        let fail = |step: Step, error: &dbus::Error| shared.server().step_failed(step, name(error));
        let (resource, conn) =
            dbus_tokio::connection::new_system_sync().map_err(|e| fail(Step::Connect, &e))?;
        let resource = tokio::spawn(resource);
        let mut session = Self {
            conn,
            resource,
            adapter: Path::from("/"),
            paths: Paths::of(generation),
            application: false,
            advertisement: false,
            _matches: Vec::new(),
        };
        match session.set_up(shared).await {
            Ok(()) => Ok(session),
            Err(state) => {
                session.close(shared).await;
                session.resource.abort();
                Err(state)
            }
        }
    }

    async fn set_up(&mut self, shared: &Arc<Shared>) -> Result<(), PeripheralState> {
        let fail = |step: Step, error: &dbus::Error| shared.server().step_failed(step, name(error));
        let root = Proxy::new(BLUEZ, "/", CALL_TIMEOUT, Arc::clone(&self.conn));
        let objects = root
            .get_managed_objects()
            .await
            .map_err(|e| fail(Step::Objects, &e))?;
        let facts = adapters(&objects);
        let chosen = adapter::choose(&facts).inspect_err(|_| {
            shared
                .server()
                .note(&format!("no usable adapter among {}", facts.len()));
        })?;
        shared
            .server()
            .adapter_found(chosen.label(), chosen.powered);
        self.adapter = Path::from(chosen.path.clone());
        self.watch(shared)
            .await
            .map_err(|e| fail(Step::Watch, &e))?;
        let cr = objects_of(shared, &self.paths);
        let mut cr = cr;
        self.conn.start_receive(
            MatchRule::new_method_call(),
            Box::new(move |message, conn| {
                let _ = cr.handle_message(message, conn);
                true
            }),
        );
        let manager = Proxy::new(
            BLUEZ,
            self.adapter.clone(),
            CALL_TIMEOUT,
            Arc::clone(&self.conn),
        );
        manager
            .method_call::<(), _, _, _>(
                GATT_MANAGER,
                "RegisterApplication",
                (self.paths.app.clone(), PropMap::new()),
            )
            .await
            .map_err(|e| fail(Step::Application, &e))?;
        self.application = true;
        shared.server().application_registered(&Service::ALL);
        self.advertise(shared).await
    }

    /// Registers the advertisement.
    async fn advertise(&mut self, shared: &Arc<Shared>) -> Result<(), PeripheralState> {
        let manager = Proxy::new(
            BLUEZ,
            self.adapter.clone(),
            CALL_TIMEOUT,
            Arc::clone(&self.conn),
        );
        match manager
            .method_call::<(), _, _, _>(
                ADVERTISING_MANAGER,
                "RegisterAdvertisement",
                (self.paths.advertisement.clone(), PropMap::new()),
            )
            .await
        {
            Ok(()) => {
                self.advertisement = true;
                shared.server().advertising_started(Some(LOCAL_NAME));
                Ok(())
            }
            Err(e) => Err(shared.server().step_failed(Step::Advertisement, name(&e))),
        }
    }

    /// Unregisters the advertisement (paused for the client limit, or at the end).
    async fn unadvertise(&mut self, shared: &Arc<Shared>) {
        if !std::mem::replace(&mut self.advertisement, false) {
            return;
        }
        let manager = Proxy::new(
            BLUEZ,
            self.adapter.clone(),
            CALL_TIMEOUT,
            Arc::clone(&self.conn),
        );
        let result = manager
            .method_call::<(), _, _, _>(
                ADVERTISING_MANAGER,
                "UnregisterAdvertisement",
                (self.paths.advertisement.clone(),),
            )
            .await;
        let note = match result {
            Ok(()) => "advertisement unregistered".to_owned(),
            Err(e) => format!(
                "unregistering the advertisement: {}",
                errors::clean_name(name(&e))
            ),
        };
        shared.server().note(&note);
    }

    /// Unregisters what is registered.
    async fn close(&mut self, shared: &Arc<Shared>) {
        self.unadvertise(shared).await;
        if std::mem::replace(&mut self.application, false) {
            let manager = Proxy::new(
                BLUEZ,
                self.adapter.clone(),
                CALL_TIMEOUT,
                Arc::clone(&self.conn),
            );
            let result = manager
                .method_call::<(), _, _, _>(
                    GATT_MANAGER,
                    "UnregisterApplication",
                    (self.paths.app.clone(),),
                )
                .await;
            let note = match result {
                Ok(()) => "application unregistered".to_owned(),
                Err(e) => format!(
                    "unregistering the application: {}",
                    errors::clean_name(name(&e))
                ),
            };
            shared.server().note(&note);
        }
    }

    /// Watches `bluetoothd` leaving the bus, the adapter's power and removal, and the
    /// connections of its devices.
    async fn watch(&mut self, shared: &Arc<Shared>) -> Result<(), dbus::Error> {
        let events = shared.events.clone();
        let owner = self
            .conn
            .add_match(
                MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged")
                    .with_sender("org.freedesktop.DBus"),
            )
            .await?
            .cb(move |_, (bus_name, _old, new): (String, String, String)| {
                if bus_name == BLUEZ && new.is_empty() {
                    let _ = events.send(Event::BluezGone);
                }
                true
            });
        let events = shared.events.clone();
        let adapter = self.adapter.to_string();
        let bluez = dbus::strings::BusName::from(BLUEZ);
        let mut rule = PropertiesPropertiesChanged::match_rule(Some(&bluez), None).static_clone();
        rule.path = Some(self.adapter.clone());
        rule.path_is_namespace = true;
        let changes = self.conn.add_match(rule).await?.cb(
            move |message: Message, (interface, changed, _): (String, PropMap, Vec<String>)| {
                let path = message.path().map(|p| p.to_string()).unwrap_or_default();
                if let Some(event) = bluez_event(&adapter, &path, &interface, &changed) {
                    let _ = events.send(event);
                }
                true
            },
        );
        let events = shared.events.clone();
        let adapter = self.adapter.clone();
        let removed = self
            .conn
            .add_match(
                ObjectManagerInterfacesRemoved::match_rule(Some(&bluez), Some(&Path::from("/")))
                    .static_clone(),
            )
            .await?
            .cb(
                move |_, (object, interfaces): (Path<'static>, Vec<String>)| {
                    if object == adapter && interfaces.iter().any(|i| i == ADAPTER) {
                        let _ = events.send(Event::AdapterRemoved);
                    }
                    true
                },
            );
        self._matches = vec![owner, changes, removed];
        Ok(())
    }

    /// Runs until asked to stop or until the pod cannot go on. Returns the state to end
    /// with, and whether BlueZ can still be reached to unregister.
    async fn serve(
        &mut self,
        shared: &Arc<Shared>,
        report: &Report,
        commands: &mut mpsc::UnboundedReceiver<Command>,
        events: &mut mpsc::UnboundedReceiver<Event>,
    ) -> (PeripheralState, bool) {
        loop {
            if let Err(state) = self.apply(shared, report).await {
                return (state, true);
            }
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Send(measurement)) => {
                        shared.server().send(&measurement, Instant::now());
                    }
                    Some(Command::Stop) | None => return (PeripheralState::Off, true),
                },
                event = events.recv() => match event {
                    // Only an advertisement BlueZ still holds; unregistering does not call
                    // `Release` (src/advertising.c, `client_remove()`).
                    Some(Event::Released) if self.advertisement => {
                        self.advertisement = false;
                        let state = shared.server().advertisement_released();
                        return (state, true);
                    }
                    None | Some(Event::Wake | Event::Powered(true) | Event::Released) => {}
                    Some(Event::BluezGone) => {
                        shared.server().note("bluetoothd left the bus");
                        return (PeripheralState::Unavailable(errors::NO_BLUETOOTHD.to_owned()), false);
                    }
                    Some(Event::Powered(false)) => {
                        shared.server().note("adapter powered off");
                        return (PeripheralState::Unavailable(errors::BLUETOOTH_OFF.to_owned()), true);
                    }
                    Some(Event::AdapterRemoved) => {
                        shared.server().note("adapter removed");
                        return (PeripheralState::Unavailable(errors::NO_ADAPTER.to_owned()), false);
                    }
                    Some(Event::Device(path, connected)) => {
                        shared.server().device_connected(&path, connected);
                    }
                },
                _ = &mut self.resource => {
                    shared.server().note("the system bus connection was lost");
                    return (PeripheralState::Unavailable(errors::NO_SYSTEM_BUS.to_owned()), false);
                }
            }
        }
    }

    /// Carries out the server's effects until there are none.
    async fn apply(
        &mut self,
        shared: &Arc<Shared>,
        report: &Report,
    ) -> Result<(), PeripheralState> {
        loop {
            let effects = shared.server().take();
            if effects.is_empty() {
                return Ok(());
            }
            for effect in effects {
                match effect {
                    Effect::Signal(signal) => report(signal),
                    Effect::Notify(value) => {
                        let path = self.paths.characteristic(Chr::Measurement);
                        let _ = self.conn.send(changed_value(&path, value));
                    }
                    Effect::Indicate { value, .. } => {
                        let path = self.paths.characteristic(Chr::ControlPoint);
                        if self.conn.send(changed_value(&path, value)).is_err() {
                            shared.server().answer_done(false);
                        }
                    }
                    Effect::PauseAdvertising => self.unadvertise(shared).await,
                    Effect::ResumeAdvertising => self.advertise(shared).await?,
                }
            }
        }
    }
}

/// The adapters among BlueZ's objects.
fn adapters(objects: &HashMap<Path<'static>, HashMap<String, PropMap>>) -> Vec<AdapterFacts> {
    let mut out: Vec<AdapterFacts> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let adapter = interfaces.get(ADAPTER)?;
            Some(AdapterFacts {
                path: path.to_string(),
                powered: prop_cast::<bool>(adapter, "Powered")
                    .copied()
                    .unwrap_or(false),
                gatt: interfaces.contains_key(GATT_MANAGER),
                advertising: interfaces.contains_key(ADVERTISING_MANAGER),
            })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// A `PropertiesChanged` of BlueZ under the adapter as an event: the adapter's power, a
/// device's connection. `None` for everything else.
fn bluez_event(adapter: &str, path: &str, interface: &str, changed: &PropMap) -> Option<Event> {
    match interface {
        ADAPTER if path == adapter => prop_cast::<bool>(changed, "Powered")
            .copied()
            .map(Event::Powered),
        DEVICE
            if path.starts_with(adapter) && path.as_bytes().get(adapter.len()) == Some(&b'/') =>
        {
            prop_cast::<bool>(changed, "Connected")
                .copied()
                .map(|connected| Event::Device(path.to_owned(), connected))
        }
        _ => None,
    }
}

/// The signal that notifies or indicates `value` (property `Value` of the characteristic).
fn changed_value(path: &Path<'static>, value: Vec<u8>) -> Message {
    let mut changed = PropMap::new();
    changed.insert(
        "Value".to_owned(),
        Variant(Box::new(value) as Box<dyn RefArg>),
    );
    PropertiesPropertiesChanged {
        interface_name: GATT_CHARACTERISTIC.to_owned(),
        changed_properties: changed,
        invalidated_properties: Vec::new(),
    }
    .to_emit_message(path)
}

/// The options of a `ReadValue` or `WriteValue` call, owned.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Options {
    device: Option<String>,
    offset: u16,
    kind: WriteKind,
    prepared: bool,
    mtu: Option<u16>,
}

impl Options {
    /// From the call's options (doc/org.bluez.GattCharacteristic.rst: `offset`, `type`,
    /// `mtu`, `device`, `link`, `prepare-authorize`). Missing or mistyped ones take their
    /// defaults; an unknown `type` counts as a request.
    fn parse(options: &PropMap) -> Self {
        let kind = match prop_cast::<String>(options, "type").map(String::as_str) {
            Some("command") => WriteKind::Command,
            Some("reliable") => WriteKind::Reliable,
            _ => WriteKind::Request,
        };
        Self {
            device: prop_cast::<Path<'static>>(options, "device").map(ToString::to_string),
            offset: prop_cast::<u16>(options, "offset").copied().unwrap_or(0),
            kind,
            prepared: prop_cast::<bool>(options, "prepare-authorize")
                .copied()
                .unwrap_or(false),
            mtu: prop_cast::<u16>(options, "mtu").copied(),
        }
    }

    fn request(&self) -> Request<'_> {
        Request {
            device: self.device.as_deref(),
            offset: self.offset,
            kind: self.kind,
            prepared: self.prepared,
            mtu: self.mtu,
        }
    }
}

/// What an object is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    App,
    Service(Service),
    Chr(Chr),
    Advertisement,
}

fn att(error: super::errors::AttError) -> MethodErr {
    MethodErr::from(error.dbus())
}

fn not_a_characteristic() -> MethodErr {
    MethodErr::from(("org.bluez.Error.NotSupported", "not a characteristic"))
}

/// The pod's objects for one start, handled through `shared`.
fn objects_of(shared: &Arc<Shared>, paths: &Paths) -> Crossroads {
    let mut cr = Crossroads::new();
    let service = service_interface(&mut cr);
    let characteristic = characteristic_interface(&mut cr, shared);
    let advertisement = advertisement_interface(&mut cr, shared);
    let manager = cr.object_manager::<Node>();
    cr.insert(paths.app.clone(), &[manager], Node::App);
    for s in Service::ALL {
        cr.insert(paths.service(s), &[service], Node::Service(s));
        for c in s.characteristics() {
            cr.insert(paths.characteristic(*c), &[characteristic], Node::Chr(*c));
        }
    }
    cr.insert(
        paths.advertisement.clone(),
        &[advertisement],
        Node::Advertisement,
    );
    cr
}

fn service_interface(cr: &mut Crossroads) -> IfaceToken<Node> {
    cr.register(GATT_SERVICE, |b| {
        b.property::<String, _>("UUID").get(|_, node| match node {
            Node::Service(s) => Ok(uuid_string(s.uuid16())),
            _ => Err(MethodErr::no_property("UUID")),
        });
        b.property::<bool, _>("Primary").get(|_, _| Ok(true));
    })
}

fn characteristic_interface(cr: &mut Crossroads, shared: &Arc<Shared>) -> IfaceToken<Node> {
    let notifying = Arc::clone(shared);
    let read = Arc::clone(shared);
    let write = Arc::clone(shared);
    let start = Arc::clone(shared);
    let stop = Arc::clone(shared);
    let confirm = Arc::clone(shared);
    cr.register(GATT_CHARACTERISTIC, move |b| {
        b.property::<String, _>("UUID").get(|_, node| match node {
            Node::Chr(c) => Ok(uuid_string(c.uuid16())),
            _ => Err(MethodErr::no_property("UUID")),
        });
        b.property::<Path<'static>, _>("Service").get(|ctx, _| {
            let path = ctx.path().to_string();
            let parent = path.rsplit_once('/').map_or("/", |(p, _)| p).to_owned();
            Ok(Path::from(parent))
        });
        b.property::<Vec<String>, _>("Flags")
            .get(|_, node| match node {
                Node::Chr(c) => Ok(c.flags().iter().map(|f| (*f).to_owned()).collect()),
                _ => Err(MethodErr::no_property("Flags")),
            });
        b.property::<bool, _>("Notifying")
            .get(move |_, node| match node {
                Node::Chr(c) => Ok(notifying.server().notifying(*c)),
                _ => Err(MethodErr::no_property("Notifying")),
            });
        b.method(
            "ReadValue",
            ("options",),
            ("value",),
            move |_, node, (options,): (PropMap,)| {
                let Node::Chr(chr) = *node else {
                    return Err(not_a_characteristic());
                };
                let options = Options::parse(&options);
                let answer = read.server().read(chr, options.request());
                read.wake();
                answer.map(|value| (value,)).map_err(att)
            },
        );
        b.method(
            "WriteValue",
            ("value", "options"),
            (),
            move |_, node, (value, options): (Vec<u8>, PropMap)| {
                let Node::Chr(chr) = *node else {
                    return Err(not_a_characteristic());
                };
                let options = Options::parse(&options);
                let answer = write
                    .server()
                    .write(chr, &value, options.request(), Instant::now());
                write.wake();
                answer.map_err(att)
            },
        );
        b.method("StartNotify", (), (), move |_, node, ()| {
            let Node::Chr(chr) = *node else {
                return Err(not_a_characteristic());
            };
            let answer = start.server().subscription(chr, ANY_DEVICE, true);
            start.wake();
            answer.map_err(att)
        });
        b.method("StopNotify", (), (), move |_, node, ()| {
            let Node::Chr(chr) = *node else {
                return Err(not_a_characteristic());
            };
            let answer = stop.server().subscription(chr, ANY_DEVICE, false);
            stop.wake();
            answer.map_err(att)
        });
        b.method("Confirm", (), (), move |_, node, ()| {
            if *node == Node::Chr(Chr::ControlPoint) {
                confirm.server().answer_done(true);
                confirm.wake();
            }
            Ok(())
        });
    })
}

fn advertisement_interface(cr: &mut Crossroads, shared: &Arc<Shared>) -> IfaceToken<Node> {
    let released = Arc::clone(shared);
    cr.register(ADVERTISEMENT, move |b| {
        b.property::<String, _>("Type")
            .get(|_, _| Ok("peripheral".to_owned()));
        b.property::<Vec<String>, _>("ServiceUUIDs")
            .get(|_, _| Ok(vec![uuid_string(RSC_SERVICE)]));
        b.property::<String, _>("LocalName")
            .get(|_, _| Ok(LOCAL_NAME.to_owned()));
        b.property::<bool, _>("Discoverable").get(|_, _| Ok(true));
        b.method("Release", (), (), move |_, _, ()| {
            let _ = released.events.send(Event::Released);
            Ok(())
        });
    })
}

#[cfg(test)]
mod tests;
