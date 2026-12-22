//! The links to the treadmill and to the heart-rate sensor: connect, cancel, retry, reconnect.

use std::time::Duration;

use fennecpace_core::control::belt::Input as BeltInput;
use fennecpace_core::safety::link::RUN_RECONNECT_DELAY;
use fennecpace_ftms::session::{Event, SessionState};

use super::sensor::SensorId;
use super::toasts::ToastKey;
use super::types::{Command, DeviceId, GattResult};
use super::view::ToastTone;
use super::{App, view};

/// How often the connect the user asked for is tried before it counts as failed. Machines often
/// miss the first attempt, for one while another device still holds them.
pub const CONNECT_TRIES: u8 = 3;

/// The pause between two of these tries.
pub const CONNECT_RETRY_DELAY: Duration = Duration::from_secs(3);

/// Why a connect failed when the link went down before it was set up.
pub(super) const CLOSED_WHILE_CONNECTING: &str = "the link closed while connecting";

/// Where the treadmill link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Link {
    /// No device wanted.
    Idle,
    /// A connect is under way. `attempt` 0 is the user's connect (also when it is tried again,
    /// see [`CONNECT_TRIES`]), above 0 a reconnect.
    Connecting { attempt: u32 },
    /// Connected (the FTMS session may still be setting up).
    Up,
    /// The link dropped, or with `attempt` 0 the user's connect failed; the next attempt is due
    /// in `retry_in`.
    Lost { retry_in: Duration, attempt: u32 },
}

impl App {
    pub(super) fn session_ready(&self) -> bool {
        self.belt.session_state() == SessionState::Ready
    }

    /// The link is up and the session on it is set up.
    pub(super) fn linked(&self) -> bool {
        self.link == Link::Up && self.session_ready()
    }

    pub(super) fn connect(&mut self, device: DeviceId) {
        // Second line of the safety notice's refusal (the first is in `intent`).
        if self.safety.due || self.run.is_some() || self.link != Link::Idle {
            return;
        }
        self.fresh_belt();
        self.backoff.reset();
        self.connect_tries = 1;
        self.failed = None;
        self.treadmill_note = None;
        self.device = Some(device.clone());
        self.link = Link::Connecting { attempt: 0 };
        self.journal.connecting(&self.device_note(&device), &0);
        self.out.push(Command::Connect(device));
    }

    pub(super) fn disconnect(&mut self, key: &str) {
        if self.run.is_some() || self.device.as_ref().is_none_or(|d| d.key() != key) {
            return;
        }
        if self.link != Link::Idle {
            self.journal.closing();
            self.out.push(Command::Disconnect);
        }
        self.let_go();
    }

    /// No treadmill is wanted any more, and the session with it is over.
    fn let_go(&mut self) {
        self.link = Link::Idle;
        self.device = None;
        self.failed = None;
        self.feed(BeltInput::Session(Event::LinkDown));
    }

    /// Whether the treadmill card with this key says "Connecting" and offers Cancel: a connect
    /// or reconnect is under way, the session is still being set up, or the link waits for its
    /// next attempt; and no run is active (see [`Self::cancel_connect`]).
    pub(super) fn treadmill_cancellable(&self, key: &str) -> bool {
        self.run.is_none()
            && self.device.as_ref().is_some_and(|d| d.key() == key)
            && matches!(
                self.link_state(),
                view::LinkState::Connecting | view::LinkState::Lost
            )
    }

    /// Whether the sensor card with this key says "Connecting" (and offers Cancel).
    pub(super) fn sensor_cancellable(&self, key: &str) -> bool {
        self.sensor.is_connecting() && self.sensor.wanted().is_some_and(|w| w.key() == key)
    }

    /// The user's Cancel on a card that says "Connecting".
    ///
    /// The attempt ends and the device goes back to idle: no toast, the saved entry stays, a
    /// link that is still made afterwards is closed again (the driver's generation, and
    /// [`Self::link_up`] / the sensor's own check for a link nobody wants). Nothing is sent to
    /// the belt; the other link is not touched.
    ///
    /// During a run the treadmill is never let go: a reconnect then is what brings back Stop
    /// and the live data, so its card offers no Cancel (the run screen has "End run and save")
    /// and a Cancel that arrives anyway changes nothing. A sensor connect can be cancelled
    /// at any time: it never reaches the belt.
    pub(super) fn cancel_connect(&mut self, key: &str) {
        if self.sensor_cancellable(key) {
            let attempt = self.sensor.attempt();
            self.journal.sensor_cancelled(&attempt);
            self.sensor.disconnect(key, &mut self.out);
            // As for a disconnect: no longer the stored sensor; its saved entry stays.
            self.release_sensor();
            return;
        }
        if !self.treadmill_cancellable(key) {
            return;
        }
        let Some(device) = self.device.clone() else {
            return;
        };
        let attempt = match self.link {
            Link::Connecting { attempt } | Link::Lost { attempt, .. } => attempt,
            Link::Idle | Link::Up => 0,
        };
        self.journal.cancelled(&self.device_note(&device), &attempt);
        self.out.push(Command::Disconnect);
        self.let_go();
    }

    pub(super) fn link_up(&mut self) {
        match self.link {
            Link::Connecting { .. } => {
                self.link = Link::Up;
                self.feed(BeltInput::Session(Event::LinkUp));
            }
            // Nobody asked for this link (any more): close it.
            Link::Idle | Link::Up | Link::Lost { .. } => self.out.push(Command::Disconnect),
        }
    }

    pub(super) fn connect_failed(&mut self, reason: &str) {
        match self.link {
            Link::Connecting { attempt: 0 } if self.connect_tries < CONNECT_TRIES => {
                self.connect_tries += 1;
                self.link = Link::Lost {
                    retry_in: CONNECT_RETRY_DELAY,
                    attempt: 0,
                };
            }
            Link::Connecting { attempt: 0 } => {
                self.link = Link::Idle;
                self.failed = self.device.clone();
                self.treadmill_note = self
                    .device
                    .as_ref()
                    .map(|d| (d.key().to_owned(), reason.to_owned()));
                self.toasts.push(
                    ToastKey::ConnectFailed,
                    "Could not connect",
                    reason,
                    ToastTone::Warning,
                );
            }
            Link::Connecting { attempt } => {
                self.link = Link::Lost {
                    retry_in: self.retry_delay(),
                    attempt: attempt.saturating_add(1),
                };
            }
            Link::Idle | Link::Up | Link::Lost { .. } => {}
        }
    }

    /// The pause before the next attempt to get a lost treadmill back. During a run it never
    /// grows beyond [`RUN_RECONNECT_DELAY`].
    pub(super) fn retry_delay(&mut self) -> Duration {
        let delay = self.backoff.next_delay();
        if self.run.is_some() {
            delay.min(RUN_RECONNECT_DELAY)
        } else {
            delay
        }
    }

    pub(super) fn link_down(&mut self) {
        self.feed(BeltInput::Session(Event::LinkDown));
        match self.link {
            Link::Up => {
                self.link = Link::Lost {
                    retry_in: self.retry_delay(),
                    attempt: 1,
                };
            }
            Link::Connecting { attempt } if attempt > 0 => {
                self.link = Link::Lost {
                    retry_in: self.retry_delay(),
                    attempt: attempt.saturating_add(1),
                };
            }
            Link::Connecting { .. } => self.connect_failed(CLOSED_WHILE_CONNECTING),
            Link::Idle | Link::Lost { .. } => {}
        }
    }

    /// Connects a sensor the user picked, and remembers it.
    pub(super) fn connect_sensor(&mut self, id: SensorId) {
        if !self.settings.heart_rate_sensors {
            return;
        }
        let Some(name) = self.sensor_offered(&id) else {
            return;
        };
        self.sensor_note = None;
        self.journal.sensor_connecting(&name);
        self.sensor.connect(id.clone(), &name, &mut self.out);
        self.change_settings(|s| s.hr_sensor = Some(id.key().to_owned()));
    }

    /// No sensor is the stored one any more.
    pub(super) fn release_sensor(&mut self) {
        self.change_settings(|s| s.hr_sensor = None);
    }

    /// A sensor connect came to nothing: `why`, on the card of the sensor asked for (`wanted`)
    /// and as a notice.
    pub(super) fn sensor_not_connected(&mut self, wanted: Option<String>, why: &str) {
        self.sensor_note = wanted.map(|key| (key, why.to_owned()));
        self.toasts.push(
            ToastKey::SensorConnectFailed,
            "Could not connect the heart-rate sensor",
            why,
            ToastTone::Warning,
        );
    }

    pub(super) fn retry_now(&mut self) {
        if let Link::Lost { attempt, .. } = self.link {
            self.link = Link::Lost {
                retry_in: Duration::ZERO,
                attempt,
            };
            self.reconnect_due(Duration::ZERO);
        }
    }

    pub(super) fn reconnect_due(&mut self, elapsed: Duration) {
        if let Link::Lost { retry_in, attempt } = self.link {
            let left = retry_in.saturating_sub(elapsed);
            if left.is_zero() {
                if let Some(device) = self.device.clone() {
                    self.link = Link::Connecting { attempt };
                    self.journal
                        .connecting(&self.device_note(&device), &attempt);
                    self.out.push(Command::Connect(device));
                } else {
                    self.link = Link::Idle;
                }
            } else {
                self.link = Link::Lost {
                    retry_in: left,
                    attempt,
                };
            }
        }
    }

    pub(super) fn gatt(&mut self, result: &GattResult) {
        let event = match result {
            GattResult::Subscribed {
                characteristic,
                result,
            } => Event::Subscribed {
                characteristic: *characteristic,
                result: *result,
            },
            GattResult::Read {
                characteristic,
                result,
            } => Event::ReadDone {
                characteristic: *characteristic,
                result: result.as_ref().map(Vec::as_slice).map_err(|e| *e),
            },
            GattResult::Written { id, result } => Event::Written {
                id: *id,
                result: *result,
            },
        };
        self.feed(BeltInput::Session(event));
    }
}
