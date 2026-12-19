//! Where the foot pod runs (feature `foot-pod`, "Send speed to a watch"). The model decides
//! when it runs and what it sends ([`crate::model::foot_pod`]); the platform does the Bluetooth
//! part and reports back how far it got.
//!
//! - Linux and Windows: `ComputerPod`, the peripheral of [`fennecpace_ble::peripheral`] (a GATT
//!   application and an advertisement registered with BlueZ over the system bus; a WinRT GATT
//!   service provider on Windows); [`platform`] gives it. The app's Bluetooth library only
//!   connects to devices; this is the other side.
//! - Elsewhere: [`NoFootPod`], unavailable. Settings show the switch disabled with "Not
//!   available on this device yet".
//! - Android: the platform crate implements [`FootPodLink`] with a GATT server and an
//!   advertiser in the app (`FootPodServer.kt`).
//!
//! Data out only. The platform reports states ([`PodState`]), diagnostics notes for the
//! session log ([`PodSignal::Note`]) and hints for the user ([`PodSignal::Hint`]), nothing else: what a watch writes is answered on the
//! platform and never comes back here. [`Pod`] keeps a failing platform from reaching a run: a
//! failure becomes a state for the status line, never an error for the caller.

use std::fmt::Debug;
use std::sync::Arc;

pub use crate::model::foot_pod::{PodHint, PodState};

/// What the platform's pod reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PodSignal {
    /// A state it reached: the status line and the session log.
    State(PodState),
    /// A diagnostics note for the session log only (a connection, a request, advertising),
    /// in plain words. Never a device's name or address: a device is a tag ("device 1") the
    /// platform gives it per start. Changes no state; rate-limited by the model.
    Note(String),
    /// What the platform suspects is in the way, for the user (`None`: cleared). Not a state:
    /// the pod goes on advertising and serving. Changes nothing that is sent.
    Hint(Option<PodHint>),
}

/// Called with every signal of the platform's pod, on any thread, any number of times.
pub type PodReport = Arc<dyn Fn(PodSignal) + Send + Sync>;

/// A platform's foot pod. Called on the driver thread: no call may block for long.
pub trait FootPodLink: Debug + Send + Sync {
    /// Whether this platform has a foot pod at all. Fixed for the life of the app.
    fn available(&self) -> bool;

    /// Starts the pod (asks for the permission it needs first, then advertises and takes
    /// connections), or starts it over if it runs. Every state and note from now on goes to
    /// `report`.
    ///
    /// # Errors
    ///
    /// Why it could not even be asked to start, in plain words.
    fn start(&self, report: PodReport) -> Result<(), String>;

    /// Stops advertising, disconnects every watch and closes the server.
    ///
    /// # Errors
    ///
    /// Why it could not be asked to stop, in plain words.
    fn stop(&self) -> Result<(), String>;

    /// Notifies this RSC Measurement to every subscribed watch. Dropped where one is still
    /// on its way.
    ///
    /// # Errors
    ///
    /// Why it could not be handed over, in plain words.
    fn send(&self, measurement: &[u8]) -> Result<(), String>;
}

/// The foot pod of this desktop platform: BlueZ on Linux, WinRT on Windows, none elsewhere
/// (Android brings its own through [`crate::Options::foot_pod`]).
#[must_use]
pub fn platform() -> Option<Arc<dyn FootPodLink>> {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        Some(Arc::new(ComputerPod::new()))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

/// A state of the peripheral as the model's state.
#[must_use]
pub fn pod_state(state: fennecpace_ble::peripheral::PeripheralState) -> PodState {
    use fennecpace_ble::peripheral::PeripheralState as P;
    match state {
        P::Off => PodState::Off,
        P::Advertising => PodState::Advertising,
        P::Connected => PodState::Connected,
        P::Subscribed => PodState::Subscribed,
        P::Unavailable(reason) => PodState::Unavailable(reason),
        P::Failed(reason) => PodState::Failed(reason),
    }
}

/// A signal of the peripheral as the model's signal.
#[must_use]
pub fn pod_signal(signal: fennecpace_ble::peripheral::Signal) -> PodSignal {
    use fennecpace_ble::peripheral::Signal as S;
    match signal {
        S::State(state) => PodSignal::State(pod_state(state)),
        S::Note(note) => PodSignal::Note(note),
    }
}

/// The computer as a foot pod (Linux through BlueZ, Windows through WinRT). Available: whether
/// this computer can advertise is only known once the system was asked; the pod reports "not
/// available" with the reason then, as on Android.
#[cfg(any(target_os = "linux", target_os = "windows"))]
#[derive(Debug)]
pub struct ComputerPod {
    peripheral: fennecpace_ble::peripheral::FootPodPeripheral,
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
impl ComputerPod {
    /// A pod that is not started.
    #[must_use]
    pub fn new() -> Self {
        Self {
            peripheral: fennecpace_ble::peripheral::FootPodPeripheral::new(
                fennecpace_ble::peripheral::Config {
                    software_revision: crate::update::build_version().to_owned(),
                },
            ),
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
impl Default for ComputerPod {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
impl FootPodLink for ComputerPod {
    fn available(&self) -> bool {
        true
    }

    fn start(&self, report: PodReport) -> Result<(), String> {
        self.peripheral
            .start(Arc::new(move |signal| report(pod_signal(signal))))
    }

    fn stop(&self) -> Result<(), String> {
        self.peripheral.stop()
    }

    fn send(&self, measurement: &[u8]) -> Result<(), String> {
        self.peripheral.send(measurement)
    }
}

/// The foot pod of a platform without one: unavailable, does nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoFootPod;

impl FootPodLink for NoFootPod {
    fn available(&self) -> bool {
        false
    }

    fn start(&self, _report: PodReport) -> Result<(), String> {
        Err("this device cannot act as a foot pod".to_owned())
    }

    fn stop(&self) -> Result<(), String> {
        Ok(())
    }

    fn send(&self, _measurement: &[u8]) -> Result<(), String> {
        Err("this device cannot act as a foot pod".to_owned())
    }
}

/// The driver's side of a [`FootPodLink`]: never fails the caller. A failed start is reported
/// as [`PodState::Failed`] through the report; a failed send or stop once on stderr.
#[derive(Debug)]
pub struct Pod {
    link: Arc<dyn FootPodLink>,
    reported: bool,
}

impl Pod {
    /// The pod of `link`.
    #[must_use]
    pub fn new(link: Arc<dyn FootPodLink>) -> Self {
        Self {
            link,
            reported: false,
        }
    }

    /// Starts the pod; states go to `report`, a failure to start too.
    pub fn start(&mut self, report: PodReport) {
        if let Err(error) = self.link.start(Arc::clone(&report)) {
            report(PodSignal::State(PodState::Failed(error)));
        }
    }

    /// Stops the pod. A failure is reported once and otherwise ignored.
    pub fn stop(&mut self) {
        let result = self.link.stop();
        self.report(result);
    }

    /// Sends one measurement. A failure is reported once and otherwise ignored.
    pub fn send(&mut self, measurement: &[u8]) {
        let result = self.link.send(measurement);
        self.report(result);
    }

    /// Whether a failure has been reported on stderr.
    #[must_use]
    pub const fn failed(&self) -> bool {
        self.reported
    }

    fn report(&mut self, result: Result<(), String>) {
        if let Err(error) = result
            && !std::mem::replace(&mut self.reported, true)
        {
            eprintln!("fennecpace: foot pod: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::sync::Mutex;

    use super::*;

    /// A pod that fails every call and counts them.
    #[derive(Debug, Default)]
    struct Broken {
        calls: Mutex<u32>,
    }

    impl FootPodLink for Broken {
        fn available(&self) -> bool {
            true
        }

        fn start(&self, _report: PodReport) -> Result<(), String> {
            *self.calls.lock().expect("lock") += 1;
            Err("no server".to_owned())
        }

        fn stop(&self) -> Result<(), String> {
            *self.calls.lock().expect("lock") += 1;
            Err("no server".to_owned())
        }

        fn send(&self, _measurement: &[u8]) -> Result<(), String> {
            *self.calls.lock().expect("lock") += 1;
            Err("no server".to_owned())
        }
    }

    #[test]
    fn peripheral_states_keep_their_reasons() {
        use fennecpace_ble::peripheral::{PeripheralState as P, Signal as S};
        let cases = [
            (P::Off, PodState::Off),
            (P::Advertising, PodState::Advertising),
            (P::Connected, PodState::Connected),
            (P::Subscribed, PodState::Subscribed),
            (
                P::Unavailable("Bluetooth is off".to_owned()),
                PodState::Unavailable("Bluetooth is off".to_owned()),
            ),
            (P::Failed("x".to_owned()), PodState::Failed("x".to_owned())),
        ];
        for (from, to) in cases {
            assert_eq!(pod_state(from), to);
        }
        assert_eq!(
            pod_signal(S::Note("device 1 connected".to_owned())),
            PodSignal::Note("device 1 connected".to_owned())
        );
    }

    #[test]
    fn linux_and_windows_have_a_desktop_foot_pod() {
        assert_eq!(
            platform().is_some(),
            cfg!(any(target_os = "linux", target_os = "windows"))
        );
        if let Some(pod) = platform() {
            assert!(pod.available());
        }
    }

    #[test]
    fn the_fallback_has_no_foot_pod() {
        assert!(!NoFootPod.available());
        assert!(NoFootPod.start(Arc::new(|_| {})).is_err());
        assert!(NoFootPod.send(&[0, 0, 0, 0]).is_err());
        assert_eq!(NoFootPod.stop(), Ok(()));
    }

    #[test]
    fn a_failed_start_is_reported_as_a_state() {
        let states = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&states);
        let mut pod = Pod::new(Arc::new(Broken::default()));
        pod.start(Arc::new(move |signal| {
            seen.lock().expect("lock").push(signal);
        }));
        assert_eq!(
            *states.lock().expect("lock"),
            [PodSignal::State(PodState::Failed("no server".to_owned()))]
        );
    }

    #[test]
    fn a_failing_pod_is_reported_once_and_keeps_being_called() {
        let broken = Arc::new(Broken::default());
        let mut pod = Pod::new(Arc::clone(&broken) as Arc<dyn FootPodLink>);
        assert!(!pod.failed());
        pod.send(&[0; 8]);
        assert!(pod.failed());
        pod.send(&[0; 8]);
        pod.stop();
        assert_eq!(*broken.calls.lock().expect("lock"), 3);
    }
}
