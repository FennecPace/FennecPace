//! [`FootPodPeripheral`]: the handle the app and the dev tool hold. The same on every platform
//! that has a peripheral (Linux through BlueZ, Windows through WinRT): every call returns at
//! once, the work is done on the pod's own thread with a current-thread tokio runtime, and
//! what happens is reported through the [`Report`] of [`FootPodPeripheral::start`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc;

use super::{Config, PeripheralState, Report, Signal};

#[cfg(target_os = "linux")]
use super::bluez::run;
#[cfg(target_os = "windows")]
use super::winrt::run;

/// What the handle asks of the pod's thread.
#[derive(Debug)]
pub(super) enum Command {
    /// Notify this RSC Measurement if a watch subscribed.
    Send(Vec<u8>),
    /// Unregister everything and end.
    Stop,
}

/// The computer as a foot pod. See the [module documentation](self).
#[derive(Debug)]
pub struct FootPodPeripheral {
    config: Config,
    /// Number of the current start; signals of an older one are dropped.
    generation: Arc<AtomicU64>,
    worker: Mutex<Option<Worker>>,
}

#[derive(Debug)]
struct Worker {
    commands: mpsc::UnboundedSender<Command>,
    done: std::sync::mpsc::Receiver<()>,
}

impl FootPodPeripheral {
    /// A pod that is not started.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            config,
            generation: Arc::new(AtomicU64::new(0)),
            worker: Mutex::new(None),
        }
    }

    fn worker(&self) -> MutexGuard<'_, Option<Worker>> {
        self.worker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the pod, or starts it over: a running one is stopped first.
    ///
    /// # Errors
    ///
    /// The thread could not be started.
    pub fn start(&self, report: Report) -> Result<(), String> {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let mut worker = self.worker();
        if let Some(old) = worker.take() {
            // Its late signals are dropped by the generation gate.
            let _ = old.commands.send(Command::Stop);
        }
        let (commands, receiver) = mpsc::unbounded_channel();
        let (done_tx, done) = std::sync::mpsc::channel();
        let gate = Arc::clone(&self.generation);
        let gated: Report = Arc::new(move |signal| {
            if gate.load(Ordering::SeqCst) == generation {
                report(signal);
            }
        });
        let config = self.config.clone();
        std::thread::Builder::new()
            .name("fennecpace-foot-pod".to_owned())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(run(config, generation, &gated, receiver)),
                    Err(e) => gated(Signal::State(PeripheralState::Failed(format!(
                        "the foot pod could not start: {e}"
                    )))),
                }
                let _ = done_tx.send(());
            })
            .map_err(|e| format!("the foot pod thread could not start: {e}"))?;
        *worker = Some(Worker { commands, done });
        Ok(())
    }

    /// Stops advertising and unregisters everything. Reports [`PeripheralState::Off`] when
    /// done. Nothing to do if it does not run.
    ///
    /// # Errors
    ///
    /// Never; the signature matches the other calls.
    pub fn stop(&self) -> Result<(), String> {
        if let Some(worker) = self.worker().as_ref() {
            let _ = worker.commands.send(Command::Stop);
        }
        Ok(())
    }

    /// Hands one RSC Measurement to the pod; it is notified if a watch subscribed, dropped
    /// otherwise.
    ///
    /// # Errors
    ///
    /// Never; a measurement for a pod that does not run is dropped.
    pub fn send(&self, measurement: &[u8]) -> Result<(), String> {
        if let Some(worker) = self.worker().as_ref() {
            let _ = worker.commands.send(Command::Send(measurement.to_vec()));
        }
        Ok(())
    }

    /// Stops the pod and waits up to `timeout` until it unregistered everything. Returns
    /// whether it finished in time (or was not running).
    pub fn stop_and_wait(&self, timeout: Duration) -> bool {
        let Some(worker) = self.worker().take() else {
            return true;
        };
        let _ = worker.commands.send(Command::Stop);
        !matches!(
            worker.done.recv_timeout(timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        )
    }
}

impl Drop for FootPodPeripheral {
    fn drop(&mut self) {
        // The thread unregisters and ends on its own.
        let _ = self.stop();
    }
}
