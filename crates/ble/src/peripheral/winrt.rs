//! The foot pod on Windows: a GATT service published through WinRT
//! (`Windows.Devices.Bluetooth.GenericAttributeProfile.GattServiceProvider`) and its
//! advertisement. A thin layer: every decision is made in [`super::server`], as on Linux.
//!
//! Source: "Bluetooth GATT Server", Microsoft Learn
//! (learn.microsoft.com/windows/apps/develop/devices-sensors/gatt-server).
//!
//! # What is published
//!
//! - One `GattServiceProvider` for Running Speed and Cadence (0x1814) with the same four
//!   characteristics, flags and values as on Linux and Android. Windows adds the Client
//!   Characteristic Configuration descriptors itself ("Generated Attributes": "if the
//!   characteristic is marked as indicatable or notifiable").
//! - **No Device Information service.** Windows reserves it: "The following Services are
//!   reserved by the system and cannot be published at this time: 1. Device Information Service
//!   (DIS) ..."; "Attempting to create a blocked service will result in
//!   BluetoothError.DisabledByPolicy". So the three strings of Linux and Android are missing
//!   here; a watch reads the computer's own Device Information instead.
//! - Advertising with `IsConnectable` and `IsDiscoverable` true: "When a service is both
//!   Discoverable and Connectable, the system will add the Service Uuid to the advertisement
//!   packet", and `IsDiscoverable` "advertises the friendly name": the advertised name is the
//!   computer's Bluetooth name, which an app cannot set.
//!
//! # Threads
//!
//! WinRT raises the request and status events on its thread pool. A read or write is answered
//! right there: the handler takes a deferral, fetches the request (`GetRequestAsync`, joined:
//! a thread pool thread may block), asks the [`Server`] and responds. Everything else goes to
//! the pod's thread as an [`Event`]; notifications and indications are sent from there.
//!
//! # What Windows gives more of than BlueZ
//!
//! Subscriptions come per device (`SubscribedClients`), and a control point answer is indicated
//! to the device that wrote (`NotifyValueForSubscribedClientAsync`); its result stands for the
//! confirmation. A device shows as connected once it makes a request or subscribes (its
//! `GattSession`), and as gone when that session closes.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use tokio::sync::mpsc;
use windows::Devices::Bluetooth::BluetoothAdapter;
use windows::Devices::Bluetooth::BluetoothError;
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicProperties, GattCommunicationStatus, GattLocalCharacteristic,
    GattLocalCharacteristicParameters, GattProtectionLevel, GattReadRequestedEventArgs,
    GattServiceProvider, GattServiceProviderAdvertisementStatus,
    GattServiceProviderAdvertisementStatusChangedEventArgs,
    GattServiceProviderAdvertisingParameters, GattSession, GattSessionStatus,
    GattSessionStatusChangedEventArgs, GattWriteOption, GattWriteRequestedEventArgs,
};
use windows::Devices::Radios::{Radio, RadioState};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows::core::{GUID, IInspectable, Ref};

use super::errors::{self, Step, state_for_bluetooth_error, state_for_hresult};
use super::handle::Command;
use super::server::{Effect, Request, Server, WriteKind};
use super::table::{Chr, Service, uuid128};
use super::{Config, PeripheralState, Report};

/// How long after an "aborted" the pod reads the advertisement's status again. Windows reports
/// "aborted" right after the request and "started" within a few hundred milliseconds (seen on
/// Windows 11 build 26200), so an abort only counts once it has lasted this long.
const ADVERTISING_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

/// What reaches the pod's thread from the event handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    /// A handler changed the server: take its effects.
    Wake,
    /// The radio is on (`true`) or not.
    Radio(bool),
    /// The provider's advertisement status (raw value) and, when the status came from the
    /// status handler, its error (raw value). `None`: read from the provider, which has no error.
    Advertisement(i32, Option<i32>),
    /// A device's session closed.
    SessionClosed(String),
}

/// What the handlers and the pod's thread share.
struct Shared {
    server: Mutex<Server>,
    events: mpsc::UnboundedSender<Event>,
    /// Open sessions by device key, with their status handler token.
    sessions: Mutex<HashMap<String, (GattSession, i64)>>,
    /// The devices subscribed per characteristic, as last seen.
    subscribed: Mutex<HashMap<Chr, BTreeSet<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn server(&self) -> MutexGuard<'_, Server> {
        lock(&self.server)
    }

    fn wake(&self) {
        let _ = self.events.send(Event::Wake);
    }
}

/// The pod's life on its thread: set up, serve, withdraw. See [`super::handle`].
pub(super) async fn run(
    config: Config,
    _generation: u64,
    report: &Report,
    mut commands: mpsc::UnboundedReceiver<Command>,
) {
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared {
        server: Mutex::new(Server::new(config)),
        events: events_tx,
        sessions: Mutex::new(HashMap::new()),
        subscribed: Mutex::new(HashMap::new()),
    });
    shared.server().begin();
    let end = match Pod::open(&shared).await {
        Err(state) => state,
        Ok(mut pod) => {
            let end = pod.serve(&shared, report, &mut commands, &mut events).await;
            pod.close(&shared);
            end
        }
    };
    for (_, (session, token)) in lock(&shared.sessions).drain() {
        let _ = session.RemoveSessionStatusChanged(token);
    }
    let mut server = shared.server();
    server.end(end);
    for effect in server.take() {
        if let Effect::Signal(signal) = effect {
            report(signal);
        }
    }
}

/// A WinRT failure of `step`: noted, and the state to end with.
fn failed(shared: &Shared, step: Step, error: &windows::core::Error) -> PeripheralState {
    let code = error.code().0;
    shared
        .server()
        .note(&format!("{}: 0x{:08X}", step.label(), code.cast_unsigned()));
    state_for_hresult(step, code)
}

/// A `BluetoothError` of `step`: noted, and the state to end with.
fn refused(shared: &Shared, step: Step, error: BluetoothError) -> PeripheralState {
    shared
        .server()
        .note(&format!("{}: Bluetooth error {}", step.label(), error.0));
    state_for_bluetooth_error(step, error.0)
}

/// A published service.
struct Pod {
    provider: GattServiceProvider,
    characteristics: Vec<(Chr, GattLocalCharacteristic, Vec<Token>)>,
    radio: Radio,
    radio_token: i64,
    status_token: i64,
    /// Advertising was asked for (and not stopped since).
    advertising: bool,
    /// The advertisement was reported out.
    out: bool,
    /// Advertising was asked for again after a lasting abort; it is asked for again only once.
    retried: bool,
    /// When to read the status again after an "aborted".
    settle_at: Option<tokio::time::Instant>,
    /// The error that came with the last "aborted" (raw value, 0 without one).
    abort_error: i32,
}

/// An event handler registration on a characteristic.
#[derive(Debug, Clone, Copy)]
enum Token {
    Read(i64),
    Write(i64),
    Subscribed(i64),
}

impl Pod {
    async fn open(shared: &Arc<Shared>) -> Result<Self, PeripheralState> {
        let adapter = match BluetoothAdapter::GetDefaultAsync() {
            Ok(operation) => operation.await,
            Err(e) => Err(e),
        };
        let Ok(adapter) = adapter else {
            shared.server().note("no default Bluetooth adapter");
            return Err(PeripheralState::Unavailable(errors::NO_ADAPTER.to_owned()));
        };
        let low_energy = adapter.IsLowEnergySupported().unwrap_or(false);
        let peripheral = adapter.IsPeripheralRoleSupported().unwrap_or(false);
        let radio = adapter
            .GetRadioAsync()
            .map_err(|e| failed(shared, Step::Objects, &e))?
            .await
            .map_err(|e| failed(shared, Step::Objects, &e))?;
        let on = radio.State().is_ok_and(|s| s == RadioState::On);
        {
            let mut server = shared.server();
            server.adapter_found("default", on);
            server.note(&format!(
                "LE supported: {}, peripheral role supported: {}",
                yes_no(low_energy),
                yes_no(peripheral)
            ));
        }
        if !low_energy || !peripheral {
            return Err(PeripheralState::Unavailable(
                errors::CANNOT_ACT_AS_SENSOR.to_owned(),
            ));
        }
        if !on {
            return Err(PeripheralState::Unavailable(
                errors::BLUETOOTH_OFF.to_owned(),
            ));
        }
        let events = shared.events.clone();
        let radio_token = radio
            .StateChanged(&TypedEventHandler::<Radio, IInspectable>::new(
                move |sender: Ref<Radio>, _| {
                    if let Ok(radio) = sender.ok() {
                        let on = radio.State().is_ok_and(|s| s == RadioState::On);
                        let _ = events.send(Event::Radio(on));
                    }
                    Ok(())
                },
            ))
            .map_err(|e| failed(shared, Step::Watch, &e))?;
        let opened = Self::publish(shared, &radio, radio_token).await;
        if opened.is_err() {
            // `close` may have removed it already; the result does not matter then.
            let _ = radio.RemoveStateChanged(radio_token);
        }
        opened
    }

    /// The second half of [`Self::open`], with the radio watched: creates the service and asks
    /// for advertising. On an error the caller stops watching the radio.
    async fn publish(
        shared: &Arc<Shared>,
        radio: &Radio,
        radio_token: i64,
    ) -> Result<Self, PeripheralState> {
        let created =
            GattServiceProvider::CreateAsync(GUID::from_u128(uuid128(Service::Rsc.uuid16())))
                .map_err(|e| failed(shared, Step::Application, &e))?
                .await
                .map_err(|e| failed(shared, Step::Application, &e))?;
        let error = created
            .Error()
            .map_err(|e| failed(shared, Step::Application, &e))?;
        if error != BluetoothError::Success {
            return Err(refused(shared, Step::Application, error));
        }
        let provider = created
            .ServiceProvider()
            .map_err(|e| failed(shared, Step::Application, &e))?;
        let events = shared.events.clone();
        let status_token = provider
            .AdvertisementStatusChanged(&TypedEventHandler::<
                GattServiceProvider,
                GattServiceProviderAdvertisementStatusChangedEventArgs,
            >::new(move |_, args: Ref<_>| {
                if let Ok(args) = args.ok() {
                    let status = args.Status().map_or(-1, |s| s.0);
                    let error = args.Error().map_or(-1, |e| e.0);
                    let _ = events.send(Event::Advertisement(status, Some(error)));
                }
                Ok(())
            }))
            .map_err(|e| failed(shared, Step::Advertisement, &e))?;
        let mut pod = Self {
            provider,
            characteristics: Vec::new(),
            radio: radio.clone(),
            radio_token,
            status_token,
            advertising: false,
            out: false,
            retried: false,
            settle_at: None,
            abort_error: 0,
        };
        if let Err(state) = pod.characteristics(shared).await {
            pod.close(shared);
            return Err(state);
        }
        {
            let mut server = shared.server();
            server.note("Device Information (0x180A) not published: Windows reserves it");
            server.application_registered(&[Service::Rsc]);
        }
        if let Err(state) = pod.advertise(shared) {
            pod.close(shared);
            return Err(state);
        }
        Ok(pod)
    }

    /// Creates the characteristics of the service and hooks up their handlers.
    async fn characteristics(&mut self, shared: &Arc<Shared>) -> Result<(), PeripheralState> {
        let fail = |e: &windows::core::Error| failed(shared, Step::Application, e);
        let service = self.provider.Service().map_err(|e| fail(&e))?;
        for &chr in Service::Rsc.characteristics() {
            let parameters = GattLocalCharacteristicParameters::new().map_err(|e| fail(&e))?;
            parameters
                .SetCharacteristicProperties(properties(chr))
                .map_err(|e| fail(&e))?;
            // No security: watches add a foot pod without pairing (as on Linux and Android).
            parameters
                .SetReadProtectionLevel(GattProtectionLevel::Plain)
                .map_err(|e| fail(&e))?;
            parameters
                .SetWriteProtectionLevel(GattProtectionLevel::Plain)
                .map_err(|e| fail(&e))?;
            let result = service
                .CreateCharacteristicAsync(GUID::from_u128(uuid128(chr.uuid16())), &parameters)
                .map_err(|e| fail(&e))?
                .await
                .map_err(|e| fail(&e))?;
            let error = result.Error().map_err(|e| fail(&e))?;
            if error != BluetoothError::Success {
                return Err(refused(shared, Step::Application, error));
            }
            let characteristic = result.Characteristic().map_err(|e| fail(&e))?;
            let mut tokens = Vec::new();
            let flags = chr.flags();
            if flags.contains(&"read") {
                let shared = Arc::clone(shared);
                let token = characteristic
                    .ReadRequested(&TypedEventHandler::<
                        GattLocalCharacteristic,
                        GattReadRequestedEventArgs,
                    >::new(move |_, args: Ref<_>| {
                        if let Ok(args) = args.ok() {
                            let _ = on_read(&shared, chr, args);
                        }
                        Ok(())
                    }))
                    .map_err(|e| fail(&e))?;
                tokens.push(Token::Read(token));
            }
            if flags.contains(&"write") {
                let shared = Arc::clone(shared);
                let token = characteristic
                    .WriteRequested(&TypedEventHandler::<
                        GattLocalCharacteristic,
                        GattWriteRequestedEventArgs,
                    >::new(move |_, args: Ref<_>| {
                        if let Ok(args) = args.ok() {
                            let _ = on_write(&shared, chr, args);
                        }
                        Ok(())
                    }))
                    .map_err(|e| fail(&e))?;
                tokens.push(Token::Write(token));
            }
            if flags.contains(&"notify") || flags.contains(&"indicate") {
                let shared = Arc::clone(shared);
                let token = characteristic
                    .SubscribedClientsChanged(&TypedEventHandler::<
                        GattLocalCharacteristic,
                        IInspectable,
                    >::new(
                        move |sender: Ref<_>, _| {
                            if let Ok(sender) = sender.ok() {
                                on_subscribed(&shared, chr, sender);
                            }
                            Ok(())
                        },
                    ))
                    .map_err(|e| fail(&e))?;
                tokens.push(Token::Subscribed(token));
            }
            self.characteristics.push((chr, characteristic, tokens));
        }
        Ok(())
    }

    fn characteristic(&self, chr: Chr) -> Option<&GattLocalCharacteristic> {
        self.characteristics
            .iter()
            .find(|(c, _, _)| *c == chr)
            .map(|(_, characteristic, _)| characteristic)
    }

    /// Asks for advertising; the outcome comes as [`Event::Advertisement`].
    fn advertise(&mut self, shared: &Arc<Shared>) -> Result<(), PeripheralState> {
        let fail = |e: &windows::core::Error| failed(shared, Step::Advertisement, e);
        let parameters = GattServiceProviderAdvertisingParameters::new().map_err(|e| fail(&e))?;
        parameters.SetIsConnectable(true).map_err(|e| fail(&e))?;
        parameters.SetIsDiscoverable(true).map_err(|e| fail(&e))?;
        self.provider
            .StartAdvertisingWithParameters(&parameters)
            .map_err(|e| fail(&e))?;
        self.advertising = true;
        shared
            .server()
            .note("advertising requested (connectable, discoverable)");
        // The status may have changed before the handler saw it.
        if let Ok(status) = self.provider.AdvertisementStatus() {
            let _ = shared.events.send(Event::Advertisement(status.0, None));
        }
        Ok(())
    }

    fn unadvertise(&mut self, shared: &Arc<Shared>) {
        self.settle_at = None;
        if !std::mem::replace(&mut self.advertising, false) {
            return;
        }
        self.out = false;
        let note = match self.provider.StopAdvertising() {
            Ok(()) => "advertising stopped".to_owned(),
            Err(e) => format!("stopping advertising: 0x{:08X}", e.code().0.cast_unsigned()),
        };
        shared.server().note(&note);
    }

    /// Stops advertising and lets go of the service and every handler.
    fn close(&mut self, shared: &Arc<Shared>) {
        self.unadvertise(shared);
        for (_, characteristic, tokens) in &self.characteristics {
            for token in tokens {
                let _ = match *token {
                    Token::Read(t) => characteristic.RemoveReadRequested(t),
                    Token::Write(t) => characteristic.RemoveWriteRequested(t),
                    Token::Subscribed(t) => characteristic.RemoveSubscribedClientsChanged(t),
                };
            }
        }
        self.characteristics.clear();
        let _ = self
            .provider
            .RemoveAdvertisementStatusChanged(self.status_token);
        let _ = self.radio.RemoveStateChanged(self.radio_token);
        shared.server().note("service withdrawn");
    }

    /// Runs until asked to stop or until the pod cannot go on. Returns the state to end with.
    async fn serve(
        &mut self,
        shared: &Arc<Shared>,
        report: &Report,
        commands: &mut mpsc::UnboundedReceiver<Command>,
        events: &mut mpsc::UnboundedReceiver<Event>,
    ) -> PeripheralState {
        loop {
            if let Err(state) = self.apply(shared, report) {
                return state;
            }
            let settle_at = self.settle_at;
            tokio::select! {
                () = async {
                    match settle_at {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(state) = self.settle(shared) {
                        return state;
                    }
                }
                command = commands.recv() => match command {
                    Some(Command::Send(measurement)) => {
                        shared.server().send(&measurement, Instant::now());
                    }
                    Some(Command::Stop) | None => return PeripheralState::Off,
                },
                event = events.recv() => match event {
                    None | Some(Event::Wake | Event::Radio(true)) => {}
                    Some(Event::Radio(false)) => {
                        shared.server().note("radio switched off");
                        return PeripheralState::Unavailable(errors::BLUETOOTH_OFF.to_owned());
                    }
                    Some(Event::SessionClosed(key)) => {
                        if let Some((session, token)) = lock(&shared.sessions).remove(&key) {
                            let _ = session.RemoveSessionStatusChanged(token);
                        }
                        shared.server().device_connected(&key, false);
                    }
                    Some(Event::Advertisement(status, error)) => {
                        if let Some(state) = self.advertisement(shared, status, error) {
                            return state;
                        }
                    }
                },
            }
        }
    }

    /// An advertisement status. Returns the state to end with, if it ends the pod.
    fn advertisement(
        &mut self,
        shared: &Arc<Shared>,
        status: i32,
        error: Option<i32>,
    ) -> Option<PeripheralState> {
        let status = GattServiceProviderAdvertisementStatus(status);
        if !self.advertising {
            return None;
        }
        shared.server().note(&match error {
            Some(error) => format!(
                "advertisement status {} reported, Bluetooth error {error}",
                status.0
            ),
            None => format!("advertisement status {} read after the request", status.0),
        });
        if status == GattServiceProviderAdvertisementStatus::Started
            || status == GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData
        {
            if !std::mem::replace(&mut self.out, true) {
                let mut server = shared.server();
                if status
                    == GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData
                {
                    server.note("advertising started without all advertisement data");
                }
                server.advertising_started(None);
            }
            self.settle_at = None;
            return None;
        }
        if status == GattServiceProviderAdvertisementStatus::Aborted {
            // Not final yet: see `ADVERTISING_SETTLE`.
            self.out = false;
            self.abort_error = error.unwrap_or(0);
            if self.settle_at.is_none() {
                self.settle_at = Some(tokio::time::Instant::now() + ADVERTISING_SETTLE);
            }
            return None;
        }
        if status == GattServiceProviderAdvertisementStatus::Stopped && self.out {
            // Stopped by the system, not by the pod (which clears `advertising` first).
            self.advertising = false;
            self.out = false;
            shared.server().note("advertising stopped by the system");
            return Some(PeripheralState::Unavailable(
                errors::ADVERTISING_REFUSED.to_owned(),
            ));
        }
        None
    }

    /// Reads the status once an "aborted" has had time to pass. Returns the state to end with, if
    /// the abort lasted through a second request too.
    fn settle(&mut self, shared: &Arc<Shared>) -> Option<PeripheralState> {
        self.settle_at = None;
        if !self.advertising {
            return None;
        }
        let status = self
            .provider
            .AdvertisementStatus()
            .unwrap_or(GattServiceProviderAdvertisementStatus::Aborted);
        if status != GattServiceProviderAdvertisementStatus::Aborted {
            return self.advertisement(shared, status.0, None);
        }
        if std::mem::replace(&mut self.retried, true) {
            self.advertising = false;
            return Some(refused(
                shared,
                Step::Advertisement,
                BluetoothError(self.abort_error),
            ));
        }
        shared
            .server()
            .note("advertisement still aborted: asking again");
        self.settle_at = Some(tokio::time::Instant::now() + ADVERTISING_SETTLE);
        self.advertise(shared).err()
    }

    /// Carries out the server's effects until there are none.
    fn apply(&mut self, shared: &Arc<Shared>, report: &Report) -> Result<(), PeripheralState> {
        loop {
            let effects = shared.server().take();
            if effects.is_empty() {
                return Ok(());
            }
            for effect in effects {
                match effect {
                    Effect::Signal(signal) => report(signal),
                    Effect::Notify(value) => {
                        if let (Some(c), Ok(b)) =
                            (self.characteristic(Chr::Measurement), buffer(&value))
                        {
                            // To every subscribed device; the results are not waited for (a
                            // measurement is dropped, never queued).
                            let _ = c.NotifyValueAsync(&b);
                        }
                    }
                    Effect::Indicate { device, value } => indicate(self, shared, &device, &value),
                    Effect::PauseAdvertising => self.unadvertise(shared),
                    Effect::ResumeAdvertising => self.advertise(shared)?,
                }
            }
        }
    }
}

/// Indicates a control point answer to the device that wrote; its result stands for the
/// confirmation.
fn indicate(pod: &Pod, shared: &Arc<Shared>, device: &str, value: &[u8]) {
    let client = pod.characteristic(Chr::ControlPoint).and_then(|c| {
        let clients = c.SubscribedClients().ok()?;
        let found = clients.into_iter().find(|client| {
            client.Session().ok().and_then(|s| key(&s)).as_deref() == Some(device)
        })?;
        Some((c.clone(), found))
    });
    let sent = client.and_then(|(characteristic, client)| {
        let b = buffer(value).ok()?;
        characteristic
            .NotifyValueForSubscribedClientAsync(&b, &client)
            .ok()
    });
    let Some(operation) = sent else {
        shared.server().answer_done(false);
        return;
    };
    let shared = Arc::clone(shared);
    tokio::spawn(async move {
        let confirmed = operation
            .await
            .and_then(|result| result.Status())
            .is_ok_and(|status| status == GattCommunicationStatus::Success);
        shared.server().answer_done(confirmed);
        shared.wake();
    });
}

/// The characteristic properties for its flags.
fn properties(chr: Chr) -> GattCharacteristicProperties {
    let mut out = GattCharacteristicProperties::None;
    for flag in chr.flags() {
        out |= match *flag {
            "read" => GattCharacteristicProperties::Read,
            "write" => GattCharacteristicProperties::Write,
            "notify" => GattCharacteristicProperties::Notify,
            "indicate" => GattCharacteristicProperties::Indicate,
            _ => GattCharacteristicProperties::None,
        };
    }
    out
}

/// A device's key: its device id string (it holds the address; it never leaves the server).
fn key(session: &GattSession) -> Option<String> {
    Some(session.DeviceId().ok()?.Id().ok()?.to_string())
}

/// The key of `session`, watched for closing from its first sighting on.
fn seen(shared: &Arc<Shared>, session: &GattSession) -> Option<String> {
    let key = key(session)?;
    let mut sessions = lock(&shared.sessions);
    if sessions.contains_key(&key) {
        return Some(key);
    }
    let events = shared.events.clone();
    let closed = key.clone();
    let token = session
        .SessionStatusChanged(&TypedEventHandler::<
            GattSession,
            GattSessionStatusChangedEventArgs,
        >::new(move |_, args: Ref<_>| {
            if let Ok(args) = args.ok()
                && args.Status().is_ok_and(|s| s == GattSessionStatus::Closed)
            {
                let _ = events.send(Event::SessionClosed(closed.clone()));
            }
            Ok(())
        }))
        .ok()?;
    sessions.insert(key.clone(), (session.clone(), token));
    drop(sessions);
    shared.server().device_connected(&key, true);
    Some(key)
}

/// Answers a read. The deferral is completed whatever came of it: Windows holds the request
/// open until then.
fn on_read(
    shared: &Arc<Shared>,
    chr: Chr,
    args: &GattReadRequestedEventArgs,
) -> windows::core::Result<()> {
    let deferral = args.GetDeferral()?;
    let answered = answer_read(shared, chr, args);
    deferral.Complete()?;
    answered
}

fn answer_read(
    shared: &Arc<Shared>,
    chr: Chr,
    args: &GattReadRequestedEventArgs,
) -> windows::core::Result<()> {
    let session = args.Session()?;
    let device = seen(shared, &session);
    let request = args.GetRequestAsync()?.join()?;
    let offset = u16::try_from(request.Offset()?).unwrap_or(u16::MAX);
    let answer = shared.server().read(
        chr,
        Request {
            device: device.as_deref(),
            offset,
            kind: WriteKind::Request,
            prepared: false,
            mtu: session.MaxPduSize().ok(),
        },
    );
    // The server has changed, also when the answer cannot be sent.
    shared.wake();
    match answer {
        Ok(value) => request.RespondWithValue(&buffer(&value)?),
        Err(error) => request.RespondWithProtocolError(error.code(false)),
    }
}

/// Takes a write and answers it. The deferral is completed as in [`on_read`].
fn on_write(
    shared: &Arc<Shared>,
    chr: Chr,
    args: &GattWriteRequestedEventArgs,
) -> windows::core::Result<()> {
    let deferral = args.GetDeferral()?;
    let answered = answer_write(shared, chr, args);
    deferral.Complete()?;
    answered
}

fn answer_write(
    shared: &Arc<Shared>,
    chr: Chr,
    args: &GattWriteRequestedEventArgs,
) -> windows::core::Result<()> {
    let session = args.Session()?;
    let device = seen(shared, &session);
    let request = args.GetRequestAsync()?.join()?;
    let value = bytes(&request.Value()?)?;
    let with_response = request.Option()? == GattWriteOption::WriteWithResponse;
    let answer = shared.server().write(
        chr,
        &value,
        Request {
            device: device.as_deref(),
            offset: u16::try_from(request.Offset()?).unwrap_or(u16::MAX),
            kind: if with_response {
                WriteKind::Request
            } else {
                WriteKind::Command
            },
            prepared: false,
            mtu: session.MaxPduSize().ok(),
        },
        Instant::now(),
    );
    let responded = match (with_response, answer) {
        (false, _) => Ok(()),
        (true, Ok(())) => request.Respond(),
        (true, Err(error)) => request.RespondWithProtocolError(error.code(true)),
    };
    shared.wake();
    responded
}

/// The subscribed devices of `chr` changed: the differences go to the server.
fn on_subscribed(shared: &Arc<Shared>, chr: Chr, characteristic: &GattLocalCharacteristic) {
    let Ok(clients) = characteristic.SubscribedClients() else {
        return;
    };
    let now: BTreeSet<String> = clients
        .into_iter()
        .filter_map(|client| client.Session().ok())
        .filter_map(|session| seen(shared, &session))
        .collect();
    let before = lock(&shared.subscribed)
        .insert(chr, now.clone())
        .unwrap_or_default();
    let mut server = shared.server();
    for added in now.difference(&before) {
        let _ = server.subscription(chr, added, true);
    }
    for removed in before.difference(&now) {
        let _ = server.subscription(chr, removed, false);
    }
    drop(server);
    shared.wake();
}

fn buffer(value: &[u8]) -> windows::core::Result<IBuffer> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(value)?;
    writer.DetachBuffer()
}

fn bytes(buffer: &IBuffer) -> windows::core::Result<Vec<u8>> {
    let length = usize::try_from(buffer.Length()?).unwrap_or_default();
    let reader = DataReader::FromBuffer(buffer)?;
    let mut out = vec![0; length];
    reader.ReadBytes(&mut out)?;
    Ok(out)
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
