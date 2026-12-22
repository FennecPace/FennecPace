//! What the foot pod answers and reports, without a bus: the platform layer hands requests and
//! events in, gets the answer back at once and collects the [`Effect`]s with [`Server::take`].
//! Time is passed in. Mirrors the Android server (`FootPodServer.kt`) rule for rule; where
//! BlueZ gives less than Android, the difference is said at the method.
//!
//! Devices are keys the platform gives (a BlueZ device object path); a key never leaves this
//! type. Notes name a device by its tag, "device 1", "device 2", given per start in the order
//! the devices show up.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::errors::{AttError, Step, clean_name, state_for};
use super::table::{Chr, Service, short};
use super::{Config, PeripheralState, Report, Signal};
use crate::rsc;

/// Devices served at the same time; a further one is refused (`FootPodServer.kt`,
/// `MAX_CLIENTS`).
pub const MAX_CLIENTS: usize = 2;
/// Diagnostics notes per start, at most: a misbehaving peer cannot flood the session log.
pub const MAX_NOTES_PER_START: u32 = 400;
/// Time between two counts of the measurements sent.
pub const COUNT_EVERY: Duration = Duration::from_secs(30);
/// Devices given a tag per start; a further one is "device ?".
pub const MAX_TAGS: usize = 32;
/// Bytes of a written value shown in a note.
pub const MAX_NOTE_BYTES: usize = 8;
/// A control point answer not confirmed in this time no longer blocks the next request: the
/// ATT transaction timeout (Core Specification, Vol 3, Part F, §3.3.3: 30 s).
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// The key of a subscription the platform cannot tie to a device: BlueZ calls `StartNotify`
/// once per characteristic, for the first subscriber, without a device.
pub const ANY_DEVICE: &str = "";

/// What the platform layer does after a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Report this to the caller.
    Signal(Signal),
    /// Notify this RSC Measurement to the subscribed devices.
    Notify(Vec<u8>),
    /// Indicate this SC Control Point answer, to `device` where the platform can address one
    /// device (BlueZ cannot: it indicates to every device that enabled indications).
    Indicate {
        /// The device that wrote the request.
        device: String,
        /// The answer.
        value: Vec<u8>,
    },
    /// Stop advertising: [`MAX_CLIENTS`] devices are served.
    PauseAdvertising,
    /// Advertise again; call [`Server::advertising_started`] or
    /// [`Server::step_failed`] with the outcome.
    ResumeAdvertising,
}

/// How a watch wrote (`WriteValue` option `type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    /// Write Request: answered.
    Request,
    /// Write Command: not answered.
    Command,
    /// Prepared ("reliable") write.
    Reliable,
}

impl WriteKind {
    fn label(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Command => "command",
            Self::Reliable => "reliable",
        }
    }
}

/// The options of a read or write request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    /// The device's key; `None` when the platform did not say.
    pub device: Option<&'a str>,
    /// Offset into the value.
    pub offset: u16,
    /// How it was written (writes only).
    pub kind: WriteKind,
    /// A prepared write being authorized (`prepare-authorize`).
    pub prepared: bool,
    /// The link's MTU, if the platform said.
    pub mtu: Option<u16>,
}

impl Request<'_> {
    /// A plain request of `device` at offset 0.
    #[must_use]
    pub const fn of(device: Option<&str>) -> Request<'_> {
        Request {
            device,
            offset: 0,
            kind: WriteKind::Request,
            prepared: false,
            mtu: None,
        }
    }
}

/// A device that showed up since the start.
#[derive(Debug, Clone)]
struct Seen {
    key: String,
    tag: String,
    /// It made a request and was served.
    client: bool,
    mtu: Option<u16>,
}

/// The pod's state for one start. See the [module documentation](self).
#[derive(Debug)]
pub struct Server {
    config: Config,
    running: bool,
    seen: Vec<Seen>,
    clients: Vec<String>,
    notes_left: u32,
    advertising: bool,
    /// Advertising was paused for the client limit.
    paused: bool,
    /// Measurement subscribers ([`ANY_DEVICE`] for BlueZ's per-characteristic sessions).
    notify: BTreeSet<String>,
    /// Control point indication subscribers.
    indicate: BTreeSet<String>,
    /// The last served device left while the measurement stays subscribed: BlueZ keeps the
    /// subscription of a bonded device after it disconnects, and no one listens now.
    orphaned: bool,
    /// A control point answer is on its way since then.
    answer_since: Option<Instant>,
    /// Offset of Set Cumulative Value, 1/10 m, added to every total distance sent.
    distance_offset: i64,
    /// The last total distance sent, 1/10 m, before the offset.
    last_total: u32,
    sent: u32,
    first_sent: bool,
    count_since: Option<Instant>,
    reported: Option<PeripheralState>,
    out: Vec<Effect>,
}

impl Server {
    /// A server, not started.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            config,
            running: false,
            seen: Vec::new(),
            clients: Vec::new(),
            notes_left: MAX_NOTES_PER_START,
            advertising: false,
            paused: false,
            notify: BTreeSet::new(),
            indicate: BTreeSet::new(),
            orphaned: false,
            answer_since: None,
            distance_offset: 0,
            last_total: 0,
            sent: 0,
            first_sent: false,
            count_since: None,
            reported: None,
            out: Vec::new(),
        }
    }

    /// A new start: everything of the last one is forgotten, the Set Cumulative Value offset
    /// too (as on Android, where it lives as long as the process but a new server starts
    /// from the model's total).
    pub fn begin(&mut self) {
        let config = self.config.clone();
        *self = Self::new(config);
        self.running = true;
    }

    /// Whether it runs (between [`Self::begin`] and [`Self::end`]).
    #[must_use]
    pub const fn running(&self) -> bool {
        self.running
    }

    /// Whether the measurement is notified now.
    #[must_use]
    pub fn subscribed(&self) -> bool {
        !self.notify.is_empty()
    }

    /// Whether `chr` notifies (measurement) or indicates (control point) to anyone now.
    #[must_use]
    pub fn notifying(&self, chr: Chr) -> bool {
        match chr {
            Chr::Measurement => !self.notify.is_empty(),
            Chr::ControlPoint => !self.indicate.is_empty(),
            _ => false,
        }
    }

    /// The effects since the last call.
    pub fn take(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.out)
    }

    // --- reports -------------------------------------------------------------------------

    /// A note for the session log; the last one of a start says that further ones are
    /// dropped.
    pub fn note(&mut self, text: &str) {
        if self.notes_left == 0 {
            return;
        }
        self.notes_left -= 1;
        let text = if self.notes_left == 0 {
            format!("{text} (further notes dropped until the next start)")
        } else {
            text.to_owned()
        };
        self.out.push(Effect::Signal(Signal::Note(text)));
    }

    /// Reports `state`, unless it was the last one reported (a reason may repeat).
    fn report(&mut self, state: PeripheralState) {
        let repeatable = matches!(
            state,
            PeripheralState::Unavailable(_) | PeripheralState::Failed(_)
        );
        if !repeatable && self.reported.as_ref() == Some(&state) {
            return;
        }
        self.reported = Some(state.clone());
        self.out.push(Effect::Signal(Signal::State(state)));
    }

    /// Subscribed, connected or advertising, from what is going on.
    fn progress(&mut self) {
        if !self.running {
            return;
        }
        if !self.notify.is_empty() && !self.orphaned {
            self.report(PeripheralState::Subscribed);
        } else if !self.clients.is_empty() {
            self.report(PeripheralState::Connected);
        } else if self.advertising {
            self.report(PeripheralState::Advertising);
        }
    }

    /// The pod stopped (asked to, or because of `state`): reports it. Call after the platform
    /// unregistered what it could.
    pub fn end(&mut self, state: PeripheralState) {
        self.running = false;
        self.advertising = false;
        self.report(state);
    }

    /// [`Self::end`], and hands the last signals to `report`; nothing else of the effects can
    /// be carried out any more.
    pub fn finish(&mut self, state: PeripheralState, report: &Report) {
        self.end(state);
        for effect in self.take() {
            if let Effect::Signal(signal) = effect {
                report(signal);
            }
        }
    }

    // --- set-up --------------------------------------------------------------------------

    /// The adapter chosen, by its label ("hci0").
    pub fn adapter_found(&mut self, label: &str, powered: bool) {
        self.note(&format!(
            "adapter {label} found (powered {})",
            yes_no(powered)
        ));
    }

    /// The GATT services were registered (BlueZ: both; Windows: only RSC, it reserves Device
    /// Information for itself).
    pub fn application_registered(&mut self, services: &[Service]) {
        let list: Vec<String> = services
            .iter()
            .map(|s| format!("0x{:04X}", s.uuid16()))
            .collect();
        self.note(&format!(
            "application registered (services {})",
            list.join(", ")
        ));
    }

    /// The advertisement is out: advertising. `local_name` is the name advertised, `None`
    /// where the platform puts the computer's name in (Windows).
    pub fn advertising_started(&mut self, local_name: Option<&str>) {
        if !self.running {
            return;
        }
        let name = local_name.unwrap_or("the computer's name");
        self.note(&format!(
            "advertisement registered (service 0x1814, local name {name})"
        ));
        self.advertising = true;
        self.progress();
    }

    /// The step failed with the D-Bus error `name`. Returns the state to end with.
    pub fn step_failed(&mut self, step: Step, name: &str) -> PeripheralState {
        self.note(&format!("{}: {}", step.label(), clean_name(name)));
        state_for(step, name)
    }

    /// The platform withdrew the advertisement (BlueZ called `LEAdvertisement1.Release`,
    /// Windows stopped it), said in `note`. Returns the state to end with.
    pub fn advertisement_released(&mut self, note: &str) -> PeripheralState {
        self.note(note);
        self.advertising = false;
        PeripheralState::Unavailable(super::errors::ADVERTISING_REFUSED.to_owned())
    }

    // --- devices ---------------------------------------------------------------------------

    fn seen_index(&mut self, key: &str) -> Option<usize> {
        if let Some(i) = self.seen.iter().position(|s| s.key == key) {
            return Some(i);
        }
        if self.seen.len() >= MAX_TAGS {
            return None;
        }
        self.seen.push(Seen {
            key: key.to_owned(),
            tag: format!("device {}", self.seen.len() + 1),
            client: false,
            mtu: None,
        });
        Some(self.seen.len() - 1)
    }

    /// The tag of a device in notes.
    fn tag(&mut self, key: &str) -> String {
        self.seen_index(key)
            .and_then(|i| self.seen.get(i))
            .map_or_else(|| "device ?".to_owned(), |s| s.tag.clone())
    }

    /// Whether `key` is served; it becomes a client at its first request, unless
    /// [`MAX_CLIENTS`] others are. Unlike Android, a refused device is not disconnected:
    /// `org.bluez.Device1.Disconnect` drops the whole link, also one the app holds to the
    /// same device as a central.
    fn client(&mut self, key: &str) -> bool {
        if self.clients.iter().any(|c| c == key) {
            return true;
        }
        let tag = self.tag(key);
        if self.clients.len() >= MAX_CLIENTS {
            self.note(&format!("{tag} refused: {MAX_CLIENTS} devices served"));
            return false;
        }
        self.clients.push(key.to_owned());
        if let Some(i) = self.seen_index(key)
            && let Some(seen) = self.seen.get_mut(i)
        {
            seen.client = true;
        }
        self.orphaned = false;
        self.note(&format!("{tag} made its first request: served"));
        self.follow_clients();
        self.progress();
        true
    }

    /// Advertise while fewer than [`MAX_CLIENTS`] devices are served; pause at the limit.
    fn follow_clients(&mut self) {
        if self.clients.len() >= MAX_CLIENTS && self.advertising {
            self.advertising = false;
            self.paused = true;
            self.note(&format!(
                "advertising paused: {} devices served",
                self.clients.len()
            ));
            self.out.push(Effect::PauseAdvertising);
        } else if self.clients.len() < MAX_CLIENTS && !self.advertising && self.paused {
            self.paused = false;
            self.note(&format!(
                "advertising restarted: {} devices served",
                self.clients.len()
            ));
            self.out.push(Effect::ResumeAdvertising);
        }
    }

    /// A device connected or disconnected (BlueZ: `Device1.Connected`). Every device of the
    /// adapter shows here, also the treadmill: only a served one is acted on.
    pub fn device_connected(&mut self, key: &str, connected: bool) {
        if !self.running {
            return;
        }
        let tag = self.tag(key);
        let served_before = self.seen.iter().any(|s| s.key == key && s.client);
        if connected {
            self.note(&format!("{tag} connected"));
            // A served device came back: BlueZ restores a bonded device's subscription
            // without a request, so it counts as served again at once.
            if served_before && !self.clients.iter().any(|c| c == key) {
                self.client(key);
            }
            return;
        }
        let was = if served_before {
            "was served"
        } else {
            "made no request"
        };
        self.note(&format!("{tag} disconnected ({was})"));
        let before = self.clients.len();
        self.clients.retain(|c| c != key);
        self.notify.remove(key);
        self.indicate.remove(key);
        if self.clients.len() == before {
            return;
        }
        if self.clients.is_empty() && !self.notify.is_empty() {
            self.orphaned = true;
        }
        self.follow_clients();
        if self.clients.is_empty() {
            // Advertising goes on (or starts again): waiting for the watch.
            self.report(PeripheralState::Advertising);
        } else {
            self.progress();
        }
    }

    // --- requests ----------------------------------------------------------------------------

    /// A read of `chr`. Answers the value from the request's offset on.
    ///
    /// # Errors
    ///
    /// Not permitted for a refused device or a characteristic without a value, invalid offset
    /// past the value's end.
    pub fn read(&mut self, chr: Chr, request: Request<'_>) -> Result<Vec<u8>, AttError> {
        let key = request.device.unwrap_or(ANY_DEVICE);
        self.mtu(key, request.mtu);
        let tag = self.tag(key);
        let answer = if self.client(key) {
            match chr.read_value(&self.config) {
                None => Err(AttError::NotPermitted),
                Some(value) => {
                    let offset = usize::from(request.offset);
                    value
                        .get(offset..)
                        .map(<[u8]>::to_vec)
                        .ok_or(AttError::InvalidOffset)
                }
            }
        } else {
            Err(AttError::NotPermitted)
        };
        self.note(&format!(
            "{tag} read {} (offset {}): {}",
            short(chr),
            request.offset,
            outcome(answer.as_ref().map(|_| ()).map_err(|e| *e))
        ));
        answer
    }

    /// A write to `chr`. Only the SC Control Point takes writes: the service's errors first
    /// (RSCS 1.0 §3.4), then the Response Code indication ([`Effect::Indicate`]). Set
    /// Cumulative Value is applied as an offset to the total distance sent; every other op
    /// code is "op code not supported". Nothing of it leaves this type.
    ///
    /// # Errors
    ///
    /// Not permitted (refused device, other characteristic), not supported (prepared write or
    /// offset), invalid length (empty), 0x81 (indications not enabled), 0x80 (an answer is
    /// still on its way).
    pub fn write(
        &mut self,
        chr: Chr,
        value: &[u8],
        request: Request<'_>,
        now: Instant,
    ) -> Result<(), AttError> {
        let key = request.device.unwrap_or(ANY_DEVICE);
        self.mtu(key, request.mtu);
        let tag = self.tag(key);
        if self
            .answer_since
            .is_some_and(|since| now.saturating_duration_since(since) >= ANSWER_TIMEOUT)
        {
            self.answer_since = None;
        }
        let served = self.client(key);
        let indicating = self.indicate.contains(key) || self.indicate.contains(ANY_DEVICE);
        let status = if !served || chr != Chr::ControlPoint {
            Err(AttError::NotPermitted)
        } else if request.kind == WriteKind::Reliable || request.prepared || request.offset != 0 {
            Err(AttError::NotSupported)
        } else if value.is_empty() {
            Err(AttError::InvalidValueLength)
        } else if !indicating {
            Err(AttError::Application(rsc::ATT_CCCD_IMPROPERLY_CONFIGURED))
        } else if self.answer_since.is_some() {
            Err(AttError::Application(
                rsc::ATT_PROCEDURE_ALREADY_IN_PROGRESS,
            ))
        } else {
            Ok(())
        };
        self.note(&format!(
            "{tag} wrote {} = {} (offset {}, type {}{}): {}",
            short(chr),
            hex(value),
            request.offset,
            request.kind.label(),
            if request.prepared { ", prepared" } else { "" },
            outcome(status)
        ));
        status?;
        let op = value.first().copied().unwrap_or_default();
        let result = match value {
            [rsc::OP_SET_CUMULATIVE_VALUE, a, b, c, d, ..] => {
                let wanted = u32::from_le_bytes([*a, *b, *c, *d]);
                self.distance_offset = i64::from(wanted) - i64::from(self.last_total);
                rsc::ResponseValue::Success
            }
            [rsc::OP_SET_CUMULATIVE_VALUE, ..] => rsc::ResponseValue::InvalidParameter,
            _ => rsc::ResponseValue::OpCodeNotSupported,
        };
        self.note(&format!(
            "{tag} control point op 0x{op:02X}: result {}",
            result.raw()
        ));
        self.answer_since = Some(now);
        self.out.push(Effect::Indicate {
            device: key.to_owned(),
            value: vec![rsc::OP_RESPONSE_CODE, op, result.raw()],
        });
        Ok(())
    }

    /// The control point answer was confirmed (BlueZ: `Confirm`), or could not be sent: the
    /// next request may come.
    pub fn answer_done(&mut self, confirmed: bool) {
        if self.answer_since.take().is_some() {
            let how = if confirmed {
                "confirmed"
            } else {
                "not delivered"
            };
            self.note(&format!("control point answer {how}"));
        }
    }

    /// A subscription of `chr` started (`on`) or stopped, for `device` where the platform
    /// knows it ([`ANY_DEVICE`] for BlueZ's `StartNotify` and `StopNotify`).
    ///
    /// # Errors
    ///
    /// Not supported for a characteristic that neither notifies nor indicates.
    pub fn subscription(&mut self, chr: Chr, device: &str, on: bool) -> Result<(), AttError> {
        let set = match chr {
            Chr::Measurement => &mut self.notify,
            Chr::ControlPoint => &mut self.indicate,
            _ => return Err(AttError::NotSupported),
        };
        if on {
            set.insert(device.to_owned());
        } else {
            set.remove(device);
        }
        let what = match (device == ANY_DEVICE, on) {
            (true, true) => "StartNotify".to_owned(),
            (true, false) => "StopNotify".to_owned(),
            (false, true) => format!("{} subscribed to", self.tag(device)),
            (false, false) => format!("{} unsubscribed from", self.tag(device)),
        };
        self.note(&format!("{what} {}", short(chr)));
        if chr == Chr::Measurement && on {
            self.orphaned = false;
        }
        if chr == Chr::ControlPoint && !on && self.indicate.is_empty() {
            self.answer_since = None;
        }
        self.progress();
        Ok(())
    }

    fn mtu(&mut self, key: &str, mtu: Option<u16>) {
        let Some(mtu) = mtu else { return };
        let Some(i) = self.seen_index(key) else {
            return;
        };
        if let Some(seen) = self.seen.get_mut(i)
            && seen.mtu != Some(mtu)
        {
            seen.mtu = Some(mtu);
            let tag = seen.tag.clone();
            self.note(&format!("{tag} MTU {mtu}"));
        }
    }

    // --- measurements ------------------------------------------------------------------------

    /// One RSC Measurement to notify: with the Set Cumulative Value offset applied, and only
    /// while subscribed; dropped otherwise. Counted for a note every [`COUNT_EVERY`].
    pub fn send(&mut self, measurement: &[u8], now: Instant) {
        if !self.running {
            return;
        }
        let value = self.with_offset(measurement);
        if !self.notify.is_empty() {
            self.out.push(Effect::Notify(value));
            self.sent = self.sent.saturating_add(1);
            if !self.first_sent {
                self.first_sent = true;
                self.note("first measurement notified");
            }
        }
        let since = *self.count_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= COUNT_EVERY {
            if self.sent > 0 || !self.notify.is_empty() {
                let subscribed = if self.notify.is_empty() {
                    "not subscribed"
                } else {
                    "subscribed"
                };
                self.note(&format!(
                    "{} measurements notified in {} s ({subscribed})",
                    self.sent,
                    COUNT_EVERY.as_secs()
                ));
            }
            self.sent = 0;
            self.count_since = Some(now);
        }
    }

    /// The measurement with the Set Cumulative Value offset applied to its total distance,
    /// held between 0 and `u32::MAX` (the service does not allow it to roll over). A value
    /// without a total distance, or too short for its flags, passes unchanged.
    #[must_use]
    pub fn with_offset(&mut self, measurement: &[u8]) -> Vec<u8> {
        let Some(&flags) = measurement.first() else {
            return measurement.to_vec();
        };
        if flags & rsc::FLAG_TOTAL_DISTANCE == 0 {
            return measurement.to_vec();
        }
        let at = if flags & rsc::FLAG_STRIDE_LENGTH != 0 {
            6
        } else {
            4
        };
        let Some(bytes) = measurement.get(at..at + 4) else {
            return measurement.to_vec();
        };
        let total = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        self.last_total = total;
        if self.distance_offset == 0 {
            return measurement.to_vec();
        }
        let shifted = (i64::from(total) + self.distance_offset).clamp(0, i64::from(u32::MAX));
        let shifted = u32::try_from(shifted).unwrap_or(u32::MAX);
        let mut out = measurement.to_vec();
        out[at..at + 4].copy_from_slice(&shifted.to_le_bytes());
        out
    }
}

/// "yes" or "no" for a note.
#[must_use]
pub fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn outcome(result: Result<(), AttError>) -> String {
    match result {
        Ok(()) => "ok".to_owned(),
        Err(error) => error.label(),
    }
}

/// Up to [`MAX_NOTE_BYTES`] bytes in hex, "none" for none.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "none".to_owned();
    }
    let shown: Vec<String> = bytes
        .iter()
        .take(MAX_NOTE_BYTES)
        .map(|b| format!("{b:02X}"))
        .collect();
    let shown = shown.join(" ");
    if bytes.len() > MAX_NOTE_BYTES {
        format!("{shown} … ({} bytes)", bytes.len())
    } else {
        shown
    }
}
