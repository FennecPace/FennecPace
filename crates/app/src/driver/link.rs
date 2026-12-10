//! One GATT link as a task: performs the model's GATT operations in order and forwards
//! notifications, over any [`Transport`].
//!
//! Waiting for a notification and performing an operation share the transport. The task waits
//! for both with `select!`; when an operation arrives, the pending
//! [`Transport::next_notification`] future is dropped, which the trait guarantees loses nothing
//! (see its cancel-safety contract).

use fennecpace_ble::timed;
use fennecpace_ftms::session::{Action, Characteristic, GattFailure};
use fennecpace_ftms::transport::{Transport, TransportError};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::Event;
use crate::model::{GattResult, Input};

enum Step {
    Operation(Option<Action>),
    Notification(Result<fennecpace_ftms::transport::Notification, TransportError>),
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
    loop {
        let step = tokio::select! {
            biased;
            action = operations.recv() => Step::Operation(action),
            note = transport.next_notification() => Step::Notification(note),
        };
        match step {
            Step::Operation(None) => {
                // The model closed the link; it is dropped whether or not the disconnect works.
                let _ = transport.disconnect().await;
                break;
            }
            Step::Operation(Some(action)) => {
                let (input, disconnected) = perform(&mut transport, action).await;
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
        Action::Write { id, value } => {
            let result = timed(transport.write(Characteristic::ControlPoint.uuid(), &value)).await;
            let disconnected = result.as_ref().is_err_and(gone);
            let result = result.map_err(|e| failure(&e));
            (
                Input::Gatt(GattResult::Written { id, result }),
                disconnected,
            )
        }
    }
}
