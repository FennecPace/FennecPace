//! The heart-rate sensor link as a task, over any [`Transport`]: set up, then forward Heart
//! Rate Measurement notifications until the link drops or the driver closes it.
//!
//! It runs next to the treadmill's link task and shares nothing with it but the event channel:
//! no GATT operation of the treadmill ever waits for the sensor. Its inputs are tagged with the
//! sensor generation, so the driver drops those of an older sensor link. It never produces an
//! input for the treadmill link.

use fennecpace_ble::heart_rate::{self, MEASUREMENT};
use fennecpace_ftms::transport::Transport;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use super::Event;
use crate::model::Input;

/// Runs the sensor link until it drops or `close` fires (or its sender is dropped). Reports
/// [`Input::SensorUp`] (or [`Input::SensorConnectFailed`] if the set-up fails), then
/// measurements, then [`Input::SensorDown`].
pub async fn run<T: Transport + Send>(
    mut transport: T,
    generation: u64,
    mut close: oneshot::Receiver<()>,
    events: UnboundedSender<Event>,
) {
    let send = |input: Input| {
        // A closed receiver means the driver is shutting down; nothing is left to tell.
        let _ = events.send(Event::Sensor(generation, input));
    };
    // Closed while connecting: the model has moved on.
    if !matches!(close.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
        let _ = transport.disconnect().await;
        return;
    }
    let set_up = tokio::select! {
        biased;
        _ = &mut close => None,
        result = heart_rate::set_up(&mut transport) => Some(result),
    };
    match set_up {
        None => {
            let _ = transport.disconnect().await;
            return;
        }
        Some(Err(error)) => {
            // A sensor without its measurement is of no use; the link is dropped either way.
            let _ = transport.disconnect().await;
            send(Input::SensorConnectFailed(format!(
                "the heart rate could not be subscribed: {error}"
            )));
            return;
        }
        Some(Ok(location)) => {
            send(Input::SensorUp);
            if let Some(value) = location {
                send(Input::SensorLocation(value));
            }
        }
    }
    loop {
        tokio::select! {
            biased;
            _ = &mut close => {
                // Closed by the model; dropped whether or not the disconnect works.
                let _ = transport.disconnect().await;
                break;
            }
            note = transport.next_notification() => match note {
                Ok(note) if note.characteristic == MEASUREMENT => {
                    send(Input::SensorMeasurement(note.value));
                }
                Ok(_) => {}
                Err(_) => {
                    // The link is broken; a failed disconnect changes nothing.
                    let _ = transport.disconnect().await;
                    break;
                }
            },
        }
    }
    send(Input::SensorDown);
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use std::time::Duration;

    use fennecpace_sim::{Effort, SimulatedHeartRateSensor};
    use tokio::sync::mpsc;

    use super::*;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    fn inputs(rx: &mut mpsc::UnboundedReceiver<Event>) -> Vec<Input> {
        let mut out = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let Event::Sensor(_, input) = event {
                out.push(input);
            }
        }
        out
    }

    #[test]
    fn sets_up_forwards_measurements_and_reports_the_drop() {
        runtime().block_on(async {
            let sim = SimulatedHeartRateSensor::new();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let (_close, close_rx) = oneshot::channel();
            let task = tokio::spawn(run(sim.connect().unwrap(), 7, close_rx, tx));
            tokio::task::yield_now().await;
            assert_eq!(
                inputs(&mut rx),
                [Input::SensorUp, Input::SensorLocation(vec![1])]
            );
            sim.advance(Duration::from_secs(1), Effort::default());
            tokio::task::yield_now().await;
            let got = inputs(&mut rx);
            assert!(
                matches!(got.as_slice(), [Input::SensorMeasurement(_)]),
                "{got:?}"
            );
            sim.set_in_range(false);
            task.await.unwrap();
            assert_eq!(inputs(&mut rx), [Input::SensorDown]);
        });
    }

    #[test]
    fn close_disconnects_the_sensor() {
        runtime().block_on(async {
            let sim = SimulatedHeartRateSensor::new();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let (close, close_rx) = oneshot::channel::<()>();
            let task = tokio::spawn(run(sim.connect().unwrap(), 1, close_rx, tx));
            tokio::task::yield_now().await;
            drop(close);
            task.await.unwrap();
            assert!(!sim.state().connected);
            assert_eq!(inputs(&mut rx).last(), Some(&Input::SensorDown));
        });
    }

    #[test]
    fn closed_before_start_sends_nothing() {
        runtime().block_on(async {
            let sim = SimulatedHeartRateSensor::new();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let (close, close_rx) = oneshot::channel::<()>();
            drop(close);
            run(sim.connect().unwrap(), 1, close_rx, tx).await;
            assert!(inputs(&mut rx).is_empty());
            assert!(!sim.state().connected);
        });
    }
}
