//! One GATT link as a task: performs the model's GATT operations in order and forwards
//! notifications, over any [`Transport`].
//!
//! Waiting for a notification and performing an operation share the transport. The task waits
//! for both with `select!`; when an operation arrives, the pending
//! [`Transport::next_notification`] future is dropped, which the trait guarantees loses nothing
//! (see its cancel-safety contract).
//!
//! Operations are done one at a time, because a GATT link carries one request at a time. A Stop
//! is the exception to "in order": it does not wait behind targets, nor for long behind a write
//! the machine does not take.

use std::collections::VecDeque;
use std::pin::pin;
use std::time::Duration;

use fennecpace_ble::timed;
use fennecpace_ftms::session::{Action, Characteristic, GattFailure};
use fennecpace_ftms::transport::{Transport, TransportError};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;

use super::Event;
use crate::model::{GattResult, Input};

enum Step {
    Operation(Option<Action>),
    Notification(Result<fennecpace_ftms::transport::Notification, TransportError>),
}

/// How long a write that is already under way may still take once a Stop waits behind it.
const STOP_WAITS: Duration = Duration::from_secs(1);

/// How often, and how far apart, a Stop is written again that the Bluetooth stack did not take:
/// it can be busy for a moment with the write that was given up.
const STOP_TRIES: u32 = 5;
const STOP_RETRY: Duration = Duration::from_millis(200);

/// Adds an operation. A Stop drops the targets and starts still waiting before it: the session
/// has given them up already (it writes a Stop over the command under way), and the belt must
/// neither wait for them nor obey them.
fn queue(waiting: &mut VecDeque<Action>, action: Action) {
    if action.is_stop() {
        waiting.retain(|earlier| !earlier.moves_belt());
    }
    waiting.push_back(action);
}

/// Performs `action` while more operations are taken in. A Stop among them does not wait longer
/// than [`STOP_WAITS`] for a write under way.
async fn perform_next<T: Transport>(
    transport: &mut T,
    action: Action,
    operations: &mut UnboundedReceiver<Action>,
    waiting: &mut VecDeque<Action>,
) -> (Input, bool) {
    let given_up = match &action {
        Action::Write { id, .. } if !action.is_stop() => Some(*id),
        _ => None,
    };
    let mut open = true;
    let mut deadline = None;
    let mut work = pin!(perform(transport, action));
    loop {
        tokio::select! {
            biased;
            done = &mut work => return done,
            more = operations.recv(), if open => match more {
                Some(more) => {
                    if more.is_stop() && deadline.is_none() {
                        deadline = Some(Instant::now() + STOP_WAITS);
                    }
                    queue(waiting, more);
                }
                None => open = false,
            },
            () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)),
                if deadline.is_some() && given_up.is_some() =>
            {
                if let Some(id) = given_up {
                    let result = Err(GattFailure::Timeout);
                    return (Input::Gatt(GattResult::Written { id, result }), false);
                }
            }
        }
    }
}

/// Writes the machine's Stop, again if the Bluetooth stack did not take it. An answer of the
/// machine, also a refusal, is final.
async fn write_stop<T: Transport>(transport: &mut T, value: &[u8]) -> Result<(), TransportError> {
    let point = Characteristic::ControlPoint.uuid();
    let mut tries = 1;
    loop {
        match timed(transport.write(point, value)).await {
            Err(TransportError::Backend(_)) if tries < STOP_TRIES => {
                tries += 1;
                tokio::time::sleep(STOP_RETRY).await;
            }
            result => return result,
        }
    }
}

/// Runs the link until it drops or `operations` closes. Sends [`Input::LinkDown`] at the end
/// either way.
pub async fn run<T: Transport + Send>(
    mut transport: T,
    generation: u64,
    mut operations: UnboundedReceiver<Action>,
    events: UnboundedSender<Event>,
) {
    let send = |input: Input| {
        // A closed receiver means the driver is shutting down; nothing is left to tell.
        let _ = events.send(Event::Input(generation, input));
    };
    let mut waiting = VecDeque::new();
    loop {
        while let Ok(action) = operations.try_recv() {
            queue(&mut waiting, action);
        }
        let step = if let Some(action) = waiting.pop_front() {
            Step::Operation(Some(action))
        } else {
            tokio::select! {
                biased;
                action = operations.recv() => Step::Operation(action),
                note = transport.next_notification() => Step::Notification(note),
            }
        };
        match step {
            Step::Operation(None) => {
                // The model closed the link; it is dropped whether or not the disconnect works.
                let _ = transport.disconnect().await;
                break;
            }
            Step::Operation(Some(action)) => {
                let (input, disconnected) =
                    perform_next(&mut transport, action, &mut operations, &mut waiting).await;
                send(input);
                if disconnected {
                    break;
                }
            }
            Step::Notification(Ok(note)) => send(Input::Notification {
                characteristic: note.characteristic,
                value: note.value,
            }),
            Step::Notification(Err(_)) => {
                // Any failure while waiting ends the link; the model reconnects. The link is
                // already broken, so a failed disconnect is expected and changes nothing.
                let _ = transport.disconnect().await;
                break;
            }
        }
    }
    send(Input::LinkDown);
}

/// Performs one GATT operation. Returns its result and whether the link is gone.
async fn perform<T: Transport>(transport: &mut T, action: Action) -> (Input, bool) {
    let gone = |e: &TransportError| matches!(e, TransportError::Disconnected);
    let failure = |e: &TransportError| GattFailure::from(e);
    match action {
        Action::Subscribe(characteristic) => {
            let result = timed(transport.subscribe(characteristic.uuid())).await;
            let disconnected = result.as_ref().is_err_and(gone);
            let result = result.map_err(|e| failure(&e));
            (
                Input::Gatt(GattResult::Subscribed {
                    characteristic,
                    result,
                }),
                disconnected,
            )
        }
        Action::Read(characteristic) => {
            let result = timed(transport.read(characteristic.uuid())).await;
            let disconnected = result.as_ref().is_err_and(gone);
            let result = result.map_err(|e| failure(&e));
            (
                Input::Gatt(GattResult::Read {
                    characteristic,
                    result,
                }),
                disconnected,
            )
        }
        Action::Write { id, ref value } => {
            let result = if action.is_stop() {
                write_stop(transport, value).await
            } else {
                timed(transport.write(Characteristic::ControlPoint.uuid(), value)).await
            };
            let disconnected = result.as_ref().is_err_and(gone);
            let result = result.map_err(|e| failure(&e));
            (
                Input::Gatt(GattResult::Written { id, result }),
                disconnected,
            )
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use std::sync::{Arc, Mutex};

    use fennecpace_ftms::session::{Output, Session, SessionConfig};
    use fennecpace_ftms::transport::Notification;
    use tokio::sync::mpsc;

    use super::*;

    const SPEED: &[u8] = &[0x02, 0xE8, 0x03];
    const PAUSE: &[u8] = &[0x08, 0x02];
    const START: &[u8] = &[0x07];
    const STOP: &[u8] = &[0x08, 0x01];

    /// A write that arrived, and when.
    type Arrival = (Vec<u8>, Instant);

    /// A link whose first `stuck` writes never end and whose next `busy` fail; it keeps the
    /// writes that arrive, with their time.
    struct Slow {
        stuck: u32,
        busy: u32,
        arrived: Arc<Mutex<Vec<Arrival>>>,
    }

    impl Transport for Slow {
        async fn read(&mut self, _: u128) -> Result<Vec<u8>, TransportError> {
            Ok(Vec::new())
        }

        async fn write(&mut self, _: u128, value: &[u8]) -> Result<(), TransportError> {
            if self.stuck > 0 {
                self.stuck -= 1;
                std::future::pending::<()>().await;
            }
            if self.busy > 0 {
                self.busy -= 1;
                return Err(TransportError::Backend("busy".into()));
            }
            self.arrived
                .lock()
                .expect("lock")
                .push((value.to_vec(), Instant::now()));
            Ok(())
        }

        async fn subscribe(&mut self, _: u128) -> Result<(), TransportError> {
            Ok(())
        }

        async fn next_notification(&mut self) -> Result<Notification, TransportError> {
            std::future::pending().await
        }

        async fn disconnect(&mut self) -> Result<(), TransportError> {
            Ok(())
        }
    }

    /// A write of `value`, under the id of the first command a session writes: only a session
    /// makes ids, and the link does not look at them.
    fn write(value: &[u8]) -> Action {
        use fennecpace_ftms::session::Event;

        let mut session = Session::new(SessionConfig::default());
        let mut out = Vec::new();
        session.handle(Event::LinkUp, &mut out);
        while let Some(Output::Do(action)) = out.pop() {
            let event = match action {
                Action::Write { id, .. } => {
                    return Action::Write {
                        id,
                        value: value.to_vec(),
                    };
                }
                Action::Subscribe(characteristic) => Event::Subscribed {
                    characteristic,
                    result: Ok(()),
                },
                Action::Read(characteristic) => Event::ReadDone {
                    characteristic,
                    result: Err(GattFailure::NotFound),
                },
            };
            session.handle(event, &mut out);
        }
        unreachable!("a session asks for control first")
    }

    /// What arrives, and how many milliseconds after the last write was asked for. The first
    /// write is under way before the others come.
    async fn arrivals(stuck: u32, busy: u32, writes: &[&[u8]]) -> Vec<(Vec<u8>, u128)> {
        let arrived = Arc::new(Mutex::new(Vec::new()));
        let (operations, rx) = mpsc::unbounded_channel();
        let (events, _kept) = mpsc::unbounded_channel();
        let link = Slow {
            stuck,
            busy,
            arrived: Arc::clone(&arrived),
        };
        let task = tokio::spawn(run(link, 0, rx, events));
        for value in writes {
            operations.send(write(value)).expect("open");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let asked = Instant::now();
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(operations);
        task.await.expect("ended");
        let arrived = arrived.lock().expect("lock");
        arrived
            .iter()
            .map(|(value, at)| (value.clone(), at.duration_since(asked).as_millis()))
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_a_second_at_most_for_a_stuck_write_and_for_no_target() {
        let seen = arrivals(1, 0, &[SPEED, SPEED, START, SPEED, STOP]).await;
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].0, STOP);
        assert!(seen[0].1 <= 1000, "{seen:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_the_stack_is_too_busy_for_is_written_again() {
        let seen = arrivals(1, 4, &[SPEED, STOP]).await;
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(seen[0].1 <= 1800, "{seen:?}");
        // A bound: after five tries the session is told.
        assert_eq!(arrivals(0, 5, &[STOP]).await, []);
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_stop_everything_is_written_in_order() {
        let seen = arrivals(0, 0, &[SPEED, PAUSE, START]).await;
        let values: Vec<_> = seen.iter().map(|(value, _)| value.as_slice()).collect();
        assert_eq!(values, [SPEED, PAUSE, START]);
        // A pause under way is no target: the Stop comes after it.
        let seen = arrivals(0, 0, &[PAUSE, STOP, START]).await;
        let values: Vec<_> = seen.iter().map(|(value, _)| value.as_slice()).collect();
        assert_eq!(values, [PAUSE, STOP, START]);
    }
}
