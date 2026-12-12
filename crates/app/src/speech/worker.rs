//! A speech engine on a thread of its own.
//!
//! The driver thread only posts orders ([`Worker::speak`] returns at once). The engine's thread
//! takes the newest order and drops the older ones still waiting: a sentence replaces the one
//! before it, as [`Speaker::speak`] promises, and speech never piles up behind a slow engine.
//! A failure on that thread is kept and handed back by the next call, so [`super::Voice`]
//! reports it once like any other.
//!
//! The engine is opened on its thread (COM wants its objects used in the apartment that made
//! them), and closed there when the [`Worker`] is dropped.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::{Speaker, prepare};

/// How often an idle engine is looked after (a finished speech program reaped).
const TICK: Duration = Duration::from_millis(200);

/// A platform's speech engine, used on the worker's thread only.
pub trait Engine {
    /// Says `text` (never empty, see [`prepare`]), cutting off what is still being said.
    ///
    /// # Errors
    ///
    /// Why it could not be said, in plain words.
    fn say(&mut self, text: &str) -> Result<(), String>;

    /// Stops speaking.
    ///
    /// # Errors
    ///
    /// Why it could not be stopped, in plain words.
    fn hush(&mut self) -> Result<(), String>;

    /// Called while no order comes in: looks after finished work.
    ///
    /// # Errors
    ///
    /// Earlier speech that failed, in plain words.
    fn tick(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// What the driver asks of the engine.
#[derive(Debug)]
enum Order {
    Say(String),
    Hush,
}

/// The driver's handle on an engine thread; dropping it closes the engine.
#[derive(Debug)]
pub struct Worker {
    orders: Sender<Order>,
    /// The first failure on the engine's thread not handed back yet.
    failure: Arc<Mutex<Option<String>>>,
}

impl Worker {
    /// Starts a thread called `name` and opens the engine on it with `open`. Waits for the
    /// opening only (on Windows: creating the voice), not for any speech.
    ///
    /// # Errors
    ///
    /// The thread could not start, or `open` failed.
    pub fn spawn<E, F>(name: &str, open: F) -> Result<Self, String>
    where
        E: Engine + 'static,
        F: FnOnce() -> Result<E, String> + Send + 'static,
    {
        let (orders, inbox) = mpsc::channel();
        let (ready, opened) = mpsc::sync_channel(1);
        let failure = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&failure);
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || match open() {
                Ok(mut engine) => {
                    // The spawner waits for this; it is gone only if it gave up.
                    let _ = ready.send(Ok(()));
                    serve(&mut engine, &inbox, &slot);
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            })
            .map_err(|e| format!("the speech thread could not start: {e}"))?;
        opened
            .recv()
            .map_err(|_| "the speech thread stopped while starting".to_owned())??;
        Ok(Self { orders, failure })
    }

    /// Whether the engine's thread kept a failure not handed back yet.
    #[cfg(test)]
    pub fn has_failure(&self) -> bool {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// Takes the failure the engine's thread kept, if any.
    pub fn take_failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn post(&self, order: Order) -> Result<(), String> {
        self.orders
            .send(order)
            .map_err(|_| "the speech thread has stopped".to_owned())
    }
}

impl Speaker for Worker {
    fn available(&self) -> bool {
        true
    }

    /// Posts `text` and returns; empty text posts nothing. Returns a failure of earlier speech.
    fn speak(&self, text: &str) -> Result<(), String> {
        let earlier = self.take_failure();
        if let Some(text) = prepare(text) {
            self.post(Order::Say(text))?;
        }
        earlier.map_or(Ok(()), Err)
    }

    /// Posts a stop and returns. Returns a failure of earlier speech.
    fn stop(&self) -> Result<(), String> {
        let earlier = self.take_failure();
        self.post(Order::Hush)?;
        earlier.map_or(Ok(()), Err)
    }
}

/// The engine's thread: carries out the newest order, looks after the engine while idle, and
/// hushes it when the [`Worker`] is gone.
fn serve(engine: &mut dyn Engine, inbox: &Receiver<Order>, failure: &Mutex<Option<String>>) {
    loop {
        let result = match inbox.recv_timeout(TICK) {
            Ok(first) => match inbox.try_iter().last().unwrap_or(first) {
                Order::Say(text) => engine.say(&text),
                Order::Hush => engine.hush(),
            },
            Err(RecvTimeoutError::Timeout) => engine.tick(),
            Err(RecvTimeoutError::Disconnected) => {
                // Nobody is left to tell.
                let _ = engine.hush();
                return;
            }
        };
        if let Err(error) = result {
            failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert(error);
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::time::Instant;

    use super::*;

    /// What the fake engine was asked, in order.
    type Log = Arc<Mutex<Vec<String>>>;

    /// Records every call. The first `say` waits for `release` when one is given, so orders
    /// can pile up behind it; a `say` of "fail" fails.
    struct Fake {
        log: Log,
        entered: Option<Sender<()>>,
        release: Option<Receiver<()>>,
    }

    impl Engine for Fake {
        fn say(&mut self, text: &str) -> Result<(), String> {
            if let (Some(entered), Some(release)) = (self.entered.take(), self.release.take()) {
                entered.send(()).expect("test waits");
                release.recv().expect("test releases");
            }
            self.log.lock().expect("lock").push(format!("say {text}"));
            if text == "fail" {
                Err("engine broke".to_owned())
            } else {
                Ok(())
            }
        }

        fn hush(&mut self) -> Result<(), String> {
            self.log.lock().expect("lock").push("hush".to_owned());
            Ok(())
        }
    }

    fn start(gate: Option<(Sender<()>, Receiver<()>)>) -> (Worker, Log) {
        let log = Log::default();
        let engine_log = Arc::clone(&log);
        let worker = Worker::spawn("test-speech", move || {
            let (entered, release) = gate.unzip();
            Ok(Fake {
                log: engine_log,
                entered,
                release,
            })
        })
        .expect("spawn");
        (worker, log)
    }

    /// Waits until `log` holds `n` entries (at most 5 s) and returns them.
    fn wait_for(log: &Log, n: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let seen = log.lock().expect("lock").clone();
            if seen.len() >= n || Instant::now() > deadline {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn sentences_reach_the_engine_in_order() {
        let (worker, log) = start(None);
        assert_eq!(worker.speak("Next: finish."), Ok(()));
        assert_eq!(wait_for(&log, 1), ["say Next: finish."]);
        assert_eq!(worker.speak("Workout complete."), Ok(()));
        assert_eq!(
            wait_for(&log, 2),
            ["say Next: finish.", "say Workout complete."]
        );
    }

    #[test]
    fn a_newer_sentence_replaces_the_ones_still_waiting() {
        let (entered, entered_rx) = mpsc::channel();
        let (release_tx, release) = mpsc::channel();
        let (worker, log) = start(Some((entered, release)));
        worker.speak("one").expect("posted");
        entered_rx.recv().expect("engine busy with one");
        // The engine is still busy: these wait, and only the newest is said.
        worker.speak("two").expect("posted");
        worker.stop().expect("posted");
        worker.speak("three").expect("posted");
        release_tx.send(()).expect("engine waits");
        assert_eq!(wait_for(&log, 2), ["say one", "say three"]);
        std::thread::sleep(TICK);
        assert_eq!(log.lock().expect("lock").len(), 2);
    }

    #[test]
    fn a_stop_after_waiting_sentences_wins() {
        let (entered, entered_rx) = mpsc::channel();
        let (release_tx, release) = mpsc::channel();
        let (worker, log) = start(Some((entered, release)));
        worker.speak("one").expect("posted");
        entered_rx.recv().expect("engine busy with one");
        worker.speak("two").expect("posted");
        worker.stop().expect("posted");
        release_tx.send(()).expect("engine waits");
        assert_eq!(wait_for(&log, 2), ["say one", "hush"]);
    }

    #[test]
    fn empty_text_posts_nothing() {
        let (worker, log) = start(None);
        assert_eq!(worker.speak(" \n "), Ok(()));
        assert_eq!(worker.speak("x"), Ok(()));
        assert_eq!(wait_for(&log, 1), ["say x"]);
    }

    #[test]
    fn an_engine_failure_comes_back_once_with_the_next_call() {
        let (worker, log) = start(None);
        assert_eq!(worker.speak("fail"), Ok(()));
        wait_for(&log, 1);
        // The engine's thread keeps the failure until the next call hands it back.
        let deadline = Instant::now() + Duration::from_secs(5);
        while worker.failure.lock().expect("lock").is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(worker.speak("ok"), Err("engine broke".to_owned()));
        // That sentence was still posted, and nothing is left to report.
        assert_eq!(wait_for(&log, 2), ["say fail", "say ok"]);
        assert_eq!(worker.speak("ok again"), Ok(()));
    }

    #[test]
    fn an_engine_that_cannot_open_is_an_error() {
        let result = Worker::spawn("test-speech", || -> Result<Fake, String> {
            Err("no voice".to_owned())
        });
        assert_eq!(result.err(), Some("no voice".to_owned()));
    }

    #[test]
    fn dropping_the_worker_hushes_the_engine() {
        let (worker, log) = start(None);
        drop(worker);
        assert_eq!(wait_for(&log, 1), ["hush"]);
    }
}
