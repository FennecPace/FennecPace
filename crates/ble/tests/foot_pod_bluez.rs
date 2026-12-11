//! The Linux foot pod end to end against a small fake of BlueZ on a private bus: the real
//! worker connects, lists the adapter, registers its application and advertisement (the fake
//! calls back into both before it answers, as `bluetoothd` does), serves a read, a
//! subscription and a notification, and unregisters when the adapter is powered off and when it
//! is stopped.
//!
//! Needs `dbus-daemon`; without it the test says so and passes. The pod talks to the system
//! bus, so the test runs itself again as a child process with `DBUS_SYSTEM_BUS_ADDRESS` set
//! to the private bus (libdbus reads it for the system bus); the child is the ignored test
//! below, which does nothing when started any other way.

#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dbus::arg::{PropMap, RefArg, Variant, prop_cast};
use dbus::blocking::stdintf::org_freedesktop_dbus::{
    ObjectManager as _, Properties as _, PropertiesPropertiesChanged,
};
use dbus::blocking::{Connection, Proxy};
use dbus::channel::{MatchingReceiver as _, Sender as _};
use dbus::message::{MatchRule, SignalArgs as _};
use dbus::{Message, Path};
use dbus_crossroads::Crossroads;
use fennecpace_ble::peripheral::{Config, FootPodPeripheral, PeripheralState, Signal};

const CHILD: &str = "FENNECPACE_TEST_FAKE_BLUEZ";
const ADAPTER: &str = "/org/bluez/hci0";
const WATCH: &str = "/org/bluez/hci0/dev_00_11_22_33_44_55";
const WAIT: Duration = Duration::from_secs(10);

#[test]
fn the_foot_pod_registers_serves_and_unregisters_with_bluez() {
    let daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut daemon) = daemon else {
        eprintln!("skipped: no dbus-daemon on this machine");
        return;
    };
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().expect("stdout"))
        .read_line(&mut address)
        .expect("bus address");
    let status = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("DBUS_SYSTEM_BUS_ADDRESS", address.trim())
        .env(CHILD, "1")
        .status()
        .expect("child runs");
    let _ = daemon.kill();
    let _ = daemon.wait();
    assert!(status.success(), "the child test failed");
}

/// What the fake saw.
#[derive(Debug, Default)]
struct Seen {
    calls: Vec<String>,
    /// The application's objects, as `GetManagedObjects` gave them during the registration.
    objects: HashMap<Path<'static>, HashMap<String, PropMap>>,
    advertisement: PropMap,
    /// The pod's unique bus name.
    sender: String,
}

/// A fake `bluetoothd`: owns `org.bluez`, lists one adapter, and calls back into an
/// application or advertisement before it answers its registration.
fn fake_bluez(
    seen: Arc<Mutex<Seen>>,
    running: Arc<AtomicBool>,
    power_off: Arc<AtomicBool>,
    ready: std::sync::mpsc::Sender<()>,
) {
    let conn = Connection::new_system().expect("private bus");
    conn.request_name("org.bluez", false, true, false)
        .expect("name");
    let callback = dbus::blocking::SyncConnection::new_system().expect("second connection");
    let mut cr = Crossroads::new();
    let manager = cr.object_manager::<()>();
    let adapter = cr.register("org.bluez.Adapter1", |b| {
        b.property::<bool, _>("Powered").get(|_, ()| Ok(true));
    });
    let gatt_seen = Arc::clone(&seen);
    let callback = Arc::new(callback);
    let gatt_callback = Arc::clone(&callback);
    let gatt = cr.register("org.bluez.GattManager1", move |b| {
        let seen = Arc::clone(&gatt_seen);
        let callback = Arc::clone(&gatt_callback);
        b.method(
            "RegisterApplication",
            ("application", "options"),
            (),
            move |ctx, (), (app, _): (Path<'static>, PropMap)| {
                let sender = ctx.message().sender().expect("sender").into_static();
                seen.lock().unwrap().sender = sender.to_string();
                // As bluetoothd: read the application before answering.
                let objects = Proxy::new(sender, app, WAIT, &*callback)
                    .get_managed_objects()
                    .expect("the application answers while it waits for us");
                let mut seen = seen.lock().unwrap();
                seen.objects = objects;
                seen.calls.push("RegisterApplication".to_owned());
                Ok(())
            },
        );
        let seen = Arc::clone(&gatt_seen);
        b.method(
            "UnregisterApplication",
            ("application",),
            (),
            move |_, (), (_,): (Path<'static>,)| {
                seen.lock()
                    .unwrap()
                    .calls
                    .push("UnregisterApplication".to_owned());
                Ok(())
            },
        );
    });
    let adv_seen = Arc::clone(&seen);
    let adv_callback = Arc::clone(&callback);
    let advertising = cr.register("org.bluez.LEAdvertisingManager1", move |b| {
        let seen = Arc::clone(&adv_seen);
        let callback = Arc::clone(&adv_callback);
        b.method(
            "RegisterAdvertisement",
            ("advertisement", "options"),
            (),
            move |ctx, (), (path, _): (Path<'static>, PropMap)| {
                let sender = ctx.message().sender().expect("sender").into_static();
                let props = Proxy::new(sender, path, WAIT, &*callback)
                    .get_all("org.bluez.LEAdvertisement1")
                    .expect("the advertisement answers");
                let mut seen = seen.lock().unwrap();
                seen.advertisement = props;
                seen.calls.push("RegisterAdvertisement".to_owned());
                Ok(())
            },
        );
        let seen = Arc::clone(&adv_seen);
        b.method(
            "UnregisterAdvertisement",
            ("advertisement",),
            (),
            move |_, (), (_,): (Path<'static>,)| {
                seen.lock()
                    .unwrap()
                    .calls
                    .push("UnregisterAdvertisement".to_owned());
                Ok(())
            },
        );
    });
    cr.insert("/", &[manager], ());
    cr.insert(ADAPTER, &[adapter, gatt, advertising], ());
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |message, conn| {
            let _ = cr.handle_message(message, conn);
            true
        }),
    );
    ready.send(()).expect("ready");
    while running.load(Ordering::SeqCst) {
        conn.process(Duration::from_millis(20)).expect("process");
        if power_off.swap(false, Ordering::SeqCst) {
            powered_off(&conn);
        }
    }
}

fn next_state(signals: &Receiver<Signal>, notes: &mut Vec<String>) -> PeripheralState {
    let until = Instant::now() + WAIT;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match signals.recv_timeout(left) {
            Ok(Signal::State(state)) => return state,
            Ok(Signal::Note(note)) => notes.push(note),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                panic!("no state in time; notes: {notes:?}")
            }
        }
    }
}

/// The object path of the characteristic with this assigned number.
fn characteristic(seen: &Seen, short: u16) -> Path<'static> {
    let uuid = format!("0000{short:04x}-0000-1000-8000-00805f9b34fb");
    seen.objects
        .iter()
        .find(|(_, i)| {
            i.get("org.bluez.GattCharacteristic1")
                .and_then(|p| prop_cast::<String>(p, "UUID"))
                == Some(&uuid)
        })
        .map(|(p, _)| p.clone())
        .expect("characteristic listed")
}

fn powered_off(conn: &Connection) {
    let mut changed = PropMap::new();
    changed.insert(
        "Powered".to_owned(),
        Variant(Box::new(false) as Box<dyn RefArg>),
    );
    let signal = PropertiesPropertiesChanged {
        interface_name: "org.bluez.Adapter1".to_owned(),
        changed_properties: changed,
        invalidated_properties: Vec::new(),
    }
    .to_emit_message(&Path::from(ADAPTER));
    conn.send(signal).expect("signal");
    conn.channel().flush();
}

#[test]
#[ignore = "the child of the test above; runs only on a private bus"]
fn child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let seen = Arc::new(Mutex::new(Seen::default()));
    let running = Arc::new(AtomicBool::new(true));
    let power_off = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready) = channel();
    let fake = {
        let seen = Arc::clone(&seen);
        let running = Arc::clone(&running);
        let power_off = Arc::clone(&power_off);
        std::thread::spawn(move || fake_bluez(seen, running, power_off, ready_tx))
    };
    ready.recv_timeout(WAIT).expect("the fake runs");

    let pod = FootPodPeripheral::new(Config {
        software_revision: "1.2.3".to_owned(),
    });
    let (tx, signals) = channel();
    let report = Arc::new(Mutex::new(tx));
    pod.start(Arc::new(move |signal| {
        let _ = report.lock().unwrap().send(signal);
    }))
    .expect("starts");
    let mut notes = Vec::new();
    assert_eq!(
        next_state(&signals, &mut notes),
        PeripheralState::Advertising
    );
    assert_eq!(
        notes,
        [
            "adapter hci0 found (powered yes)",
            "application registered (services 0x1814, 0x180A)",
            "advertisement registered (service 0x1814, local name FennecPace)",
        ]
    );
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.calls, ["RegisterApplication", "RegisterAdvertisement"]);
        let services = seen
            .objects
            .values()
            .filter(|i| i.contains_key("org.bluez.GattService1"))
            .count();
        assert_eq!(services, 2);
        assert_eq!(
            prop_cast::<String>(&seen.advertisement, "LocalName"),
            Some(&"FennecPace".to_owned())
        );
        assert_eq!(
            prop_cast::<String>(&seen.advertisement, "Type"),
            Some(&"peripheral".to_owned())
        );
    }

    // The watch, through "bluetoothd": a read, a subscription, a notification.
    let watch = Connection::new_system().expect("watch connection");
    let pod_name = {
        let seen = seen.lock().unwrap();
        let feature = characteristic(&seen, 0x2A54);
        let measurement = characteristic(&seen, 0x2A53);
        (feature, measurement)
    };
    let owner = seen.lock().unwrap().sender.clone();
    let mut options = PropMap::new();
    options.insert(
        "device".to_owned(),
        Variant(Box::new(Path::from(WATCH)) as Box<dyn RefArg>),
    );
    let (value,): (Vec<u8>,) = Proxy::new(owner.as_str(), pod_name.0.clone(), WAIT, &watch)
        .method_call("org.bluez.GattCharacteristic1", "ReadValue", (options,))
        .expect("read");
    assert_eq!(value, [0x06, 0x00]);
    assert_eq!(next_state(&signals, &mut notes), PeripheralState::Connected);

    let values = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let got = Arc::clone(&values);
    let rule = PropertiesPropertiesChanged::match_rule(None, Some(&pod_name.1)).static_clone();
    watch
        .add_match(
            rule,
            move |changed: PropertiesPropertiesChanged, _, _: &Message| {
                if let Some(v) = prop_cast::<Vec<u8>>(&changed.changed_properties, "Value") {
                    got.lock().unwrap().push(v.clone());
                }
                true
            },
        )
        .expect("match");
    let () = Proxy::new(owner.as_str(), pod_name.1.clone(), WAIT, &watch)
        .method_call("org.bluez.GattCharacteristic1", "StartNotify", ())
        .expect("subscribe");
    assert_eq!(
        next_state(&signals, &mut notes),
        PeripheralState::Subscribed
    );
    let measurement = [0x02, 0x00, 0x01, 0x00, 0x10, 0x00, 0x00, 0x00];
    pod.send(&measurement).expect("send");
    let until = Instant::now() + WAIT;
    while values.lock().unwrap().is_empty() && Instant::now() < until {
        watch.process(Duration::from_millis(50)).expect("process");
    }
    assert_eq!(*values.lock().unwrap(), [measurement.to_vec()]);

    // The adapter is powered off: the pod gives up and unregisters.
    drop(watch);
    power_off.store(true, Ordering::SeqCst);
    assert_eq!(
        next_state(&signals, &mut notes),
        PeripheralState::Unavailable("Bluetooth is off".to_owned())
    );
    assert!(
        notes.iter().any(|n| n == "adapter powered off"),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|n| n == "advertisement unregistered"),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|n| n == "application unregistered"),
        "{notes:?}"
    );

    // Started again, then stopped: off, everything unregistered once more.
    seen.lock().unwrap().calls.clear();
    let (tx, signals) = channel();
    let report = Arc::new(Mutex::new(tx));
    pod.start(Arc::new(move |signal| {
        let _ = report.lock().unwrap().send(signal);
    }))
    .expect("starts again");
    let mut notes = Vec::new();
    assert_eq!(
        next_state(&signals, &mut notes),
        PeripheralState::Advertising
    );
    assert!(pod.stop_and_wait(WAIT));
    assert_eq!(next_state(&signals, &mut notes), PeripheralState::Off);
    assert_eq!(
        seen.lock().unwrap().calls,
        [
            "RegisterApplication",
            "RegisterAdvertisement",
            "UnregisterAdvertisement",
            "UnregisterApplication",
        ]
    );
    running.store(false, Ordering::SeqCst);
    fake.join().expect("fake ends");
}
