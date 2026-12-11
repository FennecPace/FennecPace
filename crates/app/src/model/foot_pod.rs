//! "Send speed to a watch" (feature `foot-pod`): the phone (Android) or the computer (Linux,
//! Windows) acts as a Bluetooth foot pod and sends the treadmill's measured speed and the run's
//! distance to a watch.
//!
//! The model decides when the platform's foot pod runs and what it sends; the platform
//! ([`crate::foot_pod::FootPodLink`], a GATT server on Android, Linux and Windows) does the Bluetooth part and
//! reports back how far it got ([`PodState`], through [`super::Input::FootPod`]).
//!
//! # When
//!
//! The pod runs (advertises, takes connections) while all of these hold: the feature is on, the
//! user switched the setting on, the platform has a foot pod, and a treadmill is connected. A
//! connection that is lost and being restored counts as connected (the watch keeps its link
//! and gets speed 0 meanwhile); a disconnect by the user or a failed first connect does not.
//! Advertising only then keeps the time a nearby device can find the phone short.
//!
//! # What
//!
//! Once a second, and only after the watch has subscribed to the measurement, one RSC
//! Measurement ([`fennecpace_ble::rsc`]):
//!
//! - speed: the treadmill's measured speed, as the app shows it; 0 while the link to the
//!   treadmill is down or its data is older than [`super::DATA_STALE_AFTER`] (never the last
//!   value);
//! - cadence 0: the app has none;
//! - total distance: see below;
//! - walking or running: running at or above [`RUNNING_FROM`].
//!
//! Heart rate is never sent.
//!
//! # Total distance
//!
//! The service defines Total Distance as a running total that is not permitted to roll over;
//! a client works out an activity's distance from how it grows. So the value sent never goes
//! down while the app runs: it is the distance of the runs finished since the app started plus
//! the distance of the open run. Between runs it holds; a new run continues from it instead of
//! starting from 0, so a watch that stays connected across two runs never sees the total fall
//! (which it could only read as a rollover or a fault). It starts from 0 when the app starts. A
//! Set Cumulative Value from the watch is answered and applied on the platform (an offset kept
//! there), never here.
//!
//! # Safety and privacy
//!
//! Data out only. What the platform reports is a state for the status line and the session
//! log, a diagnostics note for the session log alone (rate-limited, see [`NOTE_BURST`]), or a
//! hint for the user ([`PodHint`]) that changes neither the state nor what is sent;
//! nothing a watch writes reaches the model (the control point is answered on the
//! platform), and this module never touches the treadmill link or its controller (a source
//! scan test guards that). A failing or missing pod never changes a run.

use std::time::Duration;

use fennecpace_ble::rsc::{self, Measurement};

use super::types::Command;

/// Speed from which the pod reports "running" instead of "walking", 0.01 km/h: 8.0 km/h
/// ([`rsc::RUNNING_FROM`], shared with the dev tool's `foot-pod`).
pub const RUNNING_FROM: u16 = rsc::RUNNING_FROM;

/// Time between two measurements: the service's "typically once per second".
pub const SEND_EVERY: Duration = Duration::from_secs(1);

/// Diagnostics notes of the platform taken at once, before the rate limit holds them back.
/// Chosen: a connection with its requests is about 15 notes, so a few watches trying at once
/// fit, and a misbehaving peer cannot flood the session log.
pub const NOTE_BURST: u32 = 60;

/// One more diagnostics note may pass for every this much time (up to [`NOTE_BURST`]).
pub const NOTE_REFILL: Duration = Duration::from_secs(1);

/// Longest diagnostics note taken, in characters; a longer one is cut.
pub const MAX_NOTE_CHARS: usize = 200;

/// What the platform's foot pod reports. The reasons are plain words for the status line; they
/// never name a device.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PodState {
    /// Not running.
    #[default]
    Off,
    /// Advertising: a watch can find the phone.
    Advertising,
    /// A watch is connected and has not subscribed yet.
    Connected,
    /// A watch subscribed to the measurement: measurements are sent.
    Subscribed,
    /// The user refused the Bluetooth permission the pod needs.
    PermissionRefused,
    /// The pod cannot run here now, and why (Bluetooth off, no advertising on this phone).
    Unavailable(String),
    /// The pod failed, and why.
    Failed(String),
}

impl PodState {
    /// The state as a short note for the session log.
    #[must_use]
    pub fn note(&self) -> String {
        match self {
            Self::Off => "off".to_owned(),
            Self::Advertising => "advertising".to_owned(),
            Self::Connected => "watch connected".to_owned(),
            Self::Subscribed => "watch subscribed".to_owned(),
            Self::PermissionRefused => "permission refused".to_owned(),
            Self::Unavailable(reason) => format!("not available: {reason}"),
            Self::Failed(reason) => format!("failed: {reason}"),
        }
    }
}

/// What the platform suspects is in the way, shown to the user as a hint beside the status.
/// Not a state: the pod still advertises and still serves any other watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PodHint {
    /// A device that was already paired with this phone when it connected stays linked and has
    /// not made a single request, and no device subscribed. Likely (not certainly) a watch
    /// that is paired with this phone through its own app: such a watch cannot use the same
    /// phone as its foot pod. Earbuds and other paired devices look the same.
    PairedLinkIdle,
}

impl PodHint {
    /// The hint as a short note for the session log.
    #[must_use]
    pub const fn note(self) -> &'static str {
        match self {
            Self::PairedLinkIdle => "hint shown: a paired device is linked and makes no request",
        }
    }
}

/// The tone of the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WatchTone {
    /// Off, or not available on this device.
    #[default]
    Off,
    /// Waiting for a treadmill or for the watch.
    Waiting,
    /// A watch is connected.
    Connected,
    /// Measurements are sent.
    Sending,
    /// Something needs the user: a permission, a failure.
    Attention,
}

/// The Watch section of the Devices page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WatchView {
    /// Feature `foot-pod`: the section is shown.
    pub enabled: bool,
    /// The platform has a foot pod: the switch can be used.
    pub available: bool,
    /// The setting "Send speed to a watch".
    pub on: bool,
    /// The status line.
    pub status: String,
    /// Its tone.
    pub tone: WatchTone,
    /// Text of the button beside the status ("Allow", "Try again"); empty: no button.
    pub action: String,
    /// What the switch does, for this kind of device ([`TEXT_ABOUT`]).
    pub about: String,
    /// What does not work on this kind of device ([`TEXT_LIMIT`]); empty: nothing to say.
    pub limit: String,
    /// Title of the hint beside the status ([`PodHint`]); empty: no hint shown.
    pub hint_title: String,
    /// Text of that hint.
    pub hint: String,
}

/// What the foot pod looks at, read from the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Facts {
    /// Feature on and setting on.
    pub wanted: bool,
    /// A treadmill is connected (or its lost link is being restored).
    pub treadmill: bool,
    /// Measured speed to send, 0.01 km/h; 0 without live data.
    pub speed: u16,
    /// Distance of the open run, metres; `None` outside a run.
    pub run_distance: Option<u32>,
}

/// The foot pod's state in the model. See the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FootPod {
    /// The platform has a foot pod.
    available: bool,
    /// A start was asked of the platform and no stop since.
    started: bool,
    /// What the platform reported last while started.
    state: PodState,
    /// The platform's hint while started; cleared by a start, a stop and a subscription.
    hint: Option<PodHint>,
    /// Time since the last measurement.
    since_send: Duration,
    /// Distance of the runs finished since the app started, metres.
    finished_m: u32,
    /// Distance of the open run (or of the last one, until the next tick sees it closed).
    run_m: u32,
    /// Diagnostics notes taken from the budget of [`NOTE_BURST`]; 0: the whole budget is left.
    notes_used: u32,
    /// Time towards giving one note back to the budget.
    notes_refill: Duration,
    /// Notes held back by the rate limit since the last one that passed.
    notes_dropped: u32,
}

impl FootPod {
    /// A foot pod on a platform that has (`true`) or has not one.
    #[must_use]
    pub fn new(available: bool) -> Self {
        Self {
            available,
            ..Self::default()
        }
    }

    /// Whether the platform has a foot pod.
    #[must_use]
    pub const fn available(&self) -> bool {
        self.available
    }

    /// Whether the platform was asked to run it.
    #[must_use]
    pub const fn started(&self) -> bool {
        self.started
    }

    /// What the platform reported last (`Off` while not started).
    #[must_use]
    pub const fn state(&self) -> &PodState {
        &self.state
    }

    /// The platform's hint (`None` while not started).
    #[must_use]
    pub const fn hint(&self) -> Option<PodHint> {
        self.hint
    }

    /// Starts or stops the platform's pod to match `facts`. Returns the note for the session
    /// log, if anything changed.
    pub fn settle(&mut self, facts: &Facts, out: &mut Vec<Command>) -> Option<String> {
        let run = self.available && facts.wanted && facts.treadmill;
        if run == self.started {
            return None;
        }
        self.started = run;
        self.state = PodState::Off;
        self.hint = None;
        self.since_send = Duration::ZERO;
        if run {
            out.push(Command::FootPodStart);
            Some("started".to_owned())
        } else {
            out.push(Command::FootPodStop);
            Some("stopped".to_owned())
        }
    }

    /// The platform reported `state`. Ignored while not started (a late report of a pod that
    /// was stopped). Returns the note for the session log, if it changed.
    pub fn report(&mut self, state: PodState) -> Option<String> {
        if !self.started || state == self.state {
            return None;
        }
        if state == PodState::Subscribed {
            // The first measurement goes out at the next tick. A watch uses the pod: whatever
            // was suspected is not in the way.
            self.since_send = SEND_EVERY;
            self.hint = None;
        }
        let note = state.note();
        self.state = state;
        Some(note)
    }

    /// The platform's hint (`None`: cleared). Ignored while not started, and a hint while a
    /// watch is subscribed (it would be about a device that is not in the way). Returns the
    /// note for the session log, if it changed. Changes nothing else: not the state, not what
    /// is sent.
    pub fn report_hint(&mut self, hint: Option<PodHint>) -> Option<String> {
        if !self.started || hint == self.hint {
            return None;
        }
        if hint.is_some() && self.state == PodState::Subscribed {
            return None;
        }
        self.hint = hint;
        Some(hint.map_or("hint cleared", PodHint::note).to_owned())
    }

    /// A diagnostics note of the platform. Ignored while not started. Returns what goes to the
    /// session log: nothing while the rate limit holds notes back; once one passes again, first
    /// how many were held back. Changes nothing else: not the state, not the status line.
    pub fn note(&mut self, text: &str) -> Vec<String> {
        if !self.started {
            return Vec::new();
        }
        if self.notes_used >= NOTE_BURST {
            self.notes_dropped = self.notes_dropped.saturating_add(1);
            return Vec::new();
        }
        self.notes_used += 1;
        let mut out = Vec::with_capacity(2);
        if self.notes_dropped > 0 {
            out.push(format!(
                "{} notes held back (too many)",
                std::mem::take(&mut self.notes_dropped)
            ));
        }
        out.push(text.chars().take(MAX_NOTE_CHARS).collect());
        out
    }

    /// Gives notes back to the budget as time passes.
    fn refill_notes(&mut self, elapsed: Duration) {
        if self.notes_used == 0 {
            self.notes_refill = Duration::ZERO;
            return;
        }
        self.notes_refill = self.notes_refill.saturating_add(elapsed);
        while self.notes_used > 0 && self.notes_refill >= NOTE_REFILL {
            self.notes_refill -= NOTE_REFILL;
            self.notes_used -= 1;
        }
    }

    /// The user asked to try again after a refused permission or a failure: the platform is
    /// asked to start once more.
    pub fn retry(&mut self, out: &mut Vec<Command>) {
        if self.started
            && matches!(
                self.state,
                PodState::PermissionRefused | PodState::Unavailable(_) | PodState::Failed(_)
            )
        {
            self.state = PodState::Off;
            self.hint = None;
            out.push(Command::FootPodStart);
        }
    }

    /// Time passed: keeps the total distance and, once a second while a watch is subscribed,
    /// sends one measurement.
    pub fn tick(&mut self, elapsed: Duration, facts: &Facts, out: &mut Vec<Command>) {
        self.follow_distance(facts.run_distance);
        self.refill_notes(elapsed);
        if !self.started || self.state != PodState::Subscribed {
            return;
        }
        self.since_send = self.since_send.saturating_add(elapsed);
        if self.since_send < SEND_EVERY {
            return;
        }
        // Ticks of 100 ms keep the second exact. A late tick does not make up for lost time:
        // one measurement, and the next a full second later.
        let rest = self.since_send.saturating_sub(SEND_EVERY);
        self.since_send = if rest >= SEND_EVERY {
            Duration::ZERO
        } else {
            rest
        };
        out.push(Command::FootPodSend(measurement(
            facts.speed,
            self.total_m(),
        )));
    }

    /// Total distance to send, metres: never goes down while the app runs.
    #[must_use]
    pub const fn total_m(&self) -> u32 {
        self.finished_m.saturating_add(self.run_m)
    }

    /// Adds a finished run to the total when the open run ends or a new one begins.
    fn follow_distance(&mut self, run: Option<u32>) {
        match run {
            // Outside a run: the last run is finished.
            None => {
                self.finished_m = self.finished_m.saturating_add(self.run_m);
                self.run_m = 0;
            }
            // A new run (its distance starts again below the last one's).
            Some(metres) if metres < self.run_m => {
                self.finished_m = self.finished_m.saturating_add(self.run_m);
                self.run_m = metres;
            }
            Some(metres) => self.run_m = metres,
        }
    }

    /// The Watch section for `facts`, with the feature switch `enabled`.
    #[must_use]
    pub fn view(&self, enabled: bool, on: bool, facts: &Facts) -> WatchView {
        let (status, tone, action) = self.status(on, facts);
        WatchView {
            enabled,
            available: self.available,
            on: on && self.available,
            status: status.to_owned(),
            tone,
            action: action.to_owned(),
            about: TEXT_ABOUT.to_owned(),
            limit: TEXT_LIMIT.to_owned(),
            hint_title: String::new(),
            hint: String::new(),
        }
        .with_reason(&self.state, self.started)
        .with_hint(self.shown_hint(enabled, on, facts))
    }

    /// The hint to show: only while the pod runs for a connected treadmill and no watch is
    /// subscribed.
    fn shown_hint(&self, enabled: bool, on: bool, facts: &Facts) -> Option<PodHint> {
        let running = enabled && on && self.available && self.started && facts.treadmill;
        if running && self.state != PodState::Subscribed {
            self.hint
        } else {
            None
        }
    }

    /// Status line, tone and button text.
    fn status(&self, on: bool, facts: &Facts) -> (&'static str, WatchTone, &'static str) {
        if !self.available {
            return (TEXT_UNAVAILABLE, WatchTone::Off, "");
        }
        if !on {
            return (TEXT_OFF, WatchTone::Off, "");
        }
        if !facts.treadmill || !self.started {
            return (TEXT_NO_TREADMILL, WatchTone::Waiting, "");
        }
        match self.state {
            PodState::Off | PodState::Advertising => (TEXT_WAITING, WatchTone::Waiting, ""),
            PodState::Connected => (TEXT_CONNECTED, WatchTone::Connected, ""),
            PodState::Subscribed => (TEXT_SENDING, WatchTone::Sending, ""),
            PodState::PermissionRefused => (TEXT_PERMISSION, WatchTone::Attention, "Allow"),
            // The reason is added by `with_reason`.
            PodState::Unavailable(_) => ("Not available", WatchTone::Attention, "Try again"),
            PodState::Failed(_) => ("Failed", WatchTone::Attention, "Try again"),
        }
    }
}

impl WatchView {
    /// Adds the platform's reason to a "not available" or "failed" status.
    fn with_reason(mut self, state: &PodState, started: bool) -> Self {
        if started && self.tone == WatchTone::Attention {
            match state {
                PodState::Unavailable(reason) | PodState::Failed(reason) if !reason.is_empty() => {
                    self.status = format!("{}: {reason}", self.status);
                }
                _ => {}
            }
        }
        self
    }

    /// Adds the words of `hint`, if any.
    fn with_hint(mut self, hint: Option<PodHint>) -> Self {
        if let Some(PodHint::PairedLinkIdle) = hint {
            TEXT_HINT_PAIRED_IDLE_TITLE.clone_into(&mut self.hint_title);
            TEXT_HINT_PAIRED_IDLE.clone_into(&mut self.hint);
        }
        self
    }
}

/// What the switch does: the phone acts as the foot pod on Android, the computer elsewhere.
#[cfg(target_os = "android")]
pub const TEXT_ABOUT: &str = "The phone acts as a foot pod while a treadmill is connected. While \
                              this is on, nearby devices can see your speed and distance.";
/// What the switch does: the phone acts as the foot pod on Android, the computer elsewhere.
#[cfg(not(target_os = "android"))]
pub const TEXT_ABOUT: &str = "This computer acts as a foot pod while a treadmill is connected. \
                              While this is on, nearby devices can see your speed and distance.";

/// What does not work when the phone is the foot pod: its own watch cannot use it (tried with
/// a watch and a phone: the watch reports its connection limit and never reaches the pod).
pub const TEXT_LIMIT_PHONE: &str = "A watch that is paired with this phone through its own app \
                                    cannot also use this phone as its foot pod. Use a computer \
                                    or another phone for that watch.";
/// What does not work when a computer is the foot pod: nothing known.
pub const TEXT_LIMIT_COMPUTER: &str = "";
/// What does not work on this kind of device.
#[cfg(target_os = "android")]
pub const TEXT_LIMIT: &str = TEXT_LIMIT_PHONE;
/// What does not work on this kind of device.
#[cfg(not(target_os = "android"))]
pub const TEXT_LIMIT: &str = TEXT_LIMIT_COMPUTER;

/// Hint title: a paired device is linked and makes no request ([`PodHint::PairedLinkIdle`]).
pub const TEXT_HINT_PAIRED_IDLE_TITLE: &str = "Is the watch paired with this phone?";
/// Hint text: what was seen, what it likely means, what to do. Not certain: other paired
/// devices (earbuds) look the same.
pub const TEXT_HINT_PAIRED_IDLE: &str = "A device paired with this phone is connected but has \
                                         not used the foot pod. If it is your watch, paired \
                                         through its own app, it cannot use this phone as a foot \
                                         pod. Use a computer or another phone, or remove the \
                                         watch from that app first.";

/// Status: the setting is off.
pub const TEXT_OFF: &str = "Off";
/// Status: on, no treadmill connected.
pub const TEXT_NO_TREADMILL: &str = "Waiting for a treadmill";
/// Status: advertising, no watch connected.
pub const TEXT_WAITING: &str = "Waiting for the watch";
/// Status: a watch connected, not subscribed.
pub const TEXT_CONNECTED: &str = "Watch connected";
/// Status: measurements are sent.
pub const TEXT_SENDING: &str = "Sending speed";
/// Status: the Bluetooth permission was refused.
pub const TEXT_PERMISSION: &str = "Permission needed";
/// Status: the platform has no foot pod.
pub const TEXT_UNAVAILABLE: &str = "Not available on this device yet";

/// One RSC Measurement for a measured speed (0.01 km/h) and a total distance (metres):
/// cadence 0, no stride length, total distance present, walking or running by
/// [`RUNNING_FROM`].
#[must_use]
pub fn measurement(speed: u16, total_m: u32) -> Vec<u8> {
    Measurement {
        speed: rsc::speed_raw(u32::from(speed)),
        cadence: 0,
        stride_length: None,
        total_distance: Some(rsc::distance_raw(total_m)),
        running: speed >= RUNNING_FROM,
    }
    .encode()
}

// --- the model's side ------------------------------------------------------------------------

impl super::App {
    /// The same model on a platform that has (`true`) or has not (`false`, the default) a
    /// foot pod. Without one the setting shows as not available and nothing is started.
    #[must_use]
    pub fn with_foot_pod(mut self, available: bool) -> Self {
        self.foot_pod = FootPod::new(available);
        self
    }

    /// The facts the foot pod looks at. Reads only.
    pub(super) fn foot_pod_facts(&self) -> Facts {
        let treadmill = self.device.is_some()
            && match self.link {
                super::Link::Up | super::Link::Lost { .. } => true,
                super::Link::Connecting { attempt } => attempt > 0,
                super::Link::Idle => false,
            };
        let live = self.link == super::Link::Up
            && self
                .since_data
                .is_some_and(|age| age <= super::DATA_STALE_AFTER);
        let speed = if live {
            self.last_data
                .as_ref()
                .and_then(|data| data.instantaneous_speed)
                .unwrap_or(0)
        } else {
            0
        };
        Facts {
            wanted: self.settings.foot_pod,
            treadmill,
            speed,
            run_distance: self
                .run
                .as_ref()
                .map(|run| run.recorder.summary().distance.metres()),
        }
    }

    /// Starts or stops the pod after an input.
    pub(super) fn foot_pod_settle(&mut self) {
        let facts = self.foot_pod_facts();
        if let Some(note) = self.foot_pod.settle(&facts, &mut self.out) {
            self.journal.foot_pod(&note);
        }
    }

    /// Time passed for the pod.
    pub(super) fn foot_pod_tick(&mut self, elapsed: Duration) {
        let facts = self.foot_pod_facts();
        self.foot_pod.tick(elapsed, &facts, &mut self.out);
    }

    /// The platform reported a state.
    pub(super) fn foot_pod_report(&mut self, state: PodState) {
        if let Some(note) = self.foot_pod.report(state) {
            self.journal.foot_pod(&note);
        }
    }

    /// The platform reported a hint, or cleared it.
    pub(super) fn foot_pod_hint(&mut self, hint: Option<PodHint>) {
        if let Some(note) = self.foot_pod.report_hint(hint) {
            self.journal.foot_pod(&note);
        }
    }

    /// The platform sent a diagnostics note: to the session log, within the rate limit.
    pub(super) fn foot_pod_note(&mut self, text: &str) {
        for note in self.foot_pod.note(text) {
            self.journal.foot_pod(&note);
        }
    }

    /// The setting "Send speed to a watch" was switched.
    pub(super) fn switch_foot_pod(&mut self, on: bool) {
        if !self.foot_pod.available() || self.settings.foot_pod == on {
            return;
        }
        self.settings.foot_pod = on;
        self.save();
    }

    /// The button beside the status: ask the platform again.
    pub(super) fn retry_foot_pod(&mut self) {
        self.foot_pod.retry(&mut self.out);
    }

    /// The Watch section of the Devices page.
    pub(super) fn watch_view(&self) -> WatchView {
        let facts = self.foot_pod_facts();
        // The feature `foot-pod` is stable: the card is always there with its one switch.
        self.foot_pod.view(true, self.settings.foot_pod, &facts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked(speed: u16, run_distance: Option<u32>) -> Facts {
        Facts {
            wanted: true,
            treadmill: true,
            speed,
            run_distance,
        }
    }

    fn sent(out: &[Command]) -> Vec<Vec<u8>> {
        out.iter()
            .filter_map(|c| match c {
                Command::FootPodSend(bytes) => Some(bytes.clone()),
                _ => None,
            })
            .collect()
    }

    fn subscribed_pod() -> FootPod {
        let mut pod = FootPod::new(true);
        let mut out = Vec::new();
        assert!(pod.settle(&linked(0, None), &mut out).is_some());
        assert_eq!(out, [Command::FootPodStart]);
        assert!(pod.report(PodState::Subscribed).is_some());
        pod
    }

    #[test]
    fn the_running_threshold_is_eight_kmh() {
        assert_eq!(measurement(799, 0)[0] & rsc::FLAG_RUNNING, 0);
        assert_eq!(
            measurement(800, 0)[0] & rsc::FLAG_RUNNING,
            rsc::FLAG_RUNNING
        );
    }

    #[test]
    fn a_measurement_carries_speed_no_cadence_and_the_total() {
        assert_eq!(
            measurement(1000, 1234),
            [0x06, 0xC7, 0x02, 0x00, 0x34, 0x30, 0x00, 0x00]
        );
        assert_eq!(measurement(0, 0), [0x02, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn nothing_starts_without_a_platform_pod() {
        let mut pod = FootPod::new(false);
        let mut out = Vec::new();
        assert_eq!(pod.settle(&linked(1000, None), &mut out), None);
        pod.tick(SEND_EVERY, &linked(1000, None), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn the_first_measurement_follows_the_subscription_at_the_next_tick() {
        let mut pod = subscribed_pod();
        let mut out = Vec::new();
        pod.tick(Duration::from_millis(100), &linked(1000, Some(5)), &mut out);
        assert_eq!(sent(&out), [measurement(1000, 5)]);
    }

    #[test]
    fn a_long_gap_sends_one_measurement_not_a_burst() {
        let mut pod = subscribed_pod();
        let mut out = Vec::new();
        pod.tick(Duration::from_secs(10), &linked(1000, None), &mut out);
        assert_eq!(sent(&out).len(), 1);
        pod.tick(Duration::from_millis(1), &linked(1000, None), &mut out);
        assert_eq!(sent(&out).len(), 1);
    }

    #[test]
    fn a_late_report_after_a_stop_is_ignored() {
        let mut pod = subscribed_pod();
        let mut out = Vec::new();
        let gone = Facts {
            treadmill: false,
            ..linked(0, None)
        };
        assert_eq!(pod.settle(&gone, &mut out), Some("stopped".to_owned()));
        assert_eq!(out, [Command::FootPodStop]);
        assert_eq!(pod.report(PodState::Connected), None);
        assert_eq!(pod.state(), &PodState::Off);
    }

    #[test]
    fn the_total_never_goes_down() {
        let mut pod = FootPod::new(true);
        let mut out = Vec::new();
        pod.tick(SEND_EVERY, &linked(0, Some(0)), &mut out);
        pod.tick(SEND_EVERY, &linked(0, Some(1500)), &mut out);
        assert_eq!(pod.total_m(), 1500);
        // The run ended: the total holds.
        pod.tick(SEND_EVERY, &linked(0, None), &mut out);
        assert_eq!(pod.total_m(), 1500);
        // A new run starts from 0 and adds to it.
        pod.tick(SEND_EVERY, &linked(0, Some(0)), &mut out);
        pod.tick(SEND_EVERY, &linked(0, Some(200)), &mut out);
        assert_eq!(pod.total_m(), 1700);
        // A new run seen without a tick in between.
        pod.tick(SEND_EVERY, &linked(0, Some(50)), &mut out);
        assert_eq!(pod.total_m(), 1750);
    }

    #[test]
    fn the_total_saturates() {
        let mut pod = FootPod::new(true);
        let mut out = Vec::new();
        pod.tick(SEND_EVERY, &linked(0, Some(u32::MAX)), &mut out);
        pod.tick(SEND_EVERY, &linked(0, None), &mut out);
        pod.tick(SEND_EVERY, &linked(0, Some(10)), &mut out);
        assert_eq!(pod.total_m(), u32::MAX);
        assert_eq!(measurement(0, pod.total_m())[4..], u32::MAX.to_le_bytes());
    }

    #[test]
    fn retry_asks_again_only_after_a_refusal_or_failure() {
        let mut pod = subscribed_pod();
        let mut out = Vec::new();
        pod.retry(&mut out);
        assert!(out.is_empty());
        for state in [
            PodState::PermissionRefused,
            PodState::Unavailable("Bluetooth is off".to_owned()),
            PodState::Failed("advertising failed".to_owned()),
        ] {
            assert!(pod.report(state).is_some());
            pod.retry(&mut out);
            assert_eq!(out.pop(), Some(Command::FootPodStart));
            assert_eq!(pod.state(), &PodState::Off);
        }
    }
}
