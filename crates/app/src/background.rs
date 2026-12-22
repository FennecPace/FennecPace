//! Work on a thread of its own that always answers: whoever asked shows "busy" until then.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};

/// Runs `work` on a thread of its own named `name` and hands what it gives to `done`, so
/// neither the window nor the driver waits for it. If no thread can be started (then on the
/// calling thread) or `work` panics, `done` gets `failed` with the reason.
pub(crate) fn on_own_thread<T: 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + Send + 'static,
    failed: impl FnOnce(String) -> T + Send + 'static,
) {
    // Kept here too, so a thread that cannot be started still answers.
    let slot = Arc::new(Mutex::new(Some((done, failed))));
    let answer = Arc::clone(&slot);
    let started = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(work));
            if let Some((done, failed)) = take(&answer) {
                done(result.unwrap_or_else(|_| failed("it ended unexpectedly".to_owned())));
            }
        });
    if let Err(error) = started
        && let Some((done, failed)) = take(&slot)
    {
        done(failed(format!("no thread could be started: {error}")));
    }
}

fn take<T>(slot: &Mutex<Option<T>>) -> Option<T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner).take()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;

    fn answer_of(
        name: &str,
        work: impl FnOnce() -> Result<u32, String> + Send + 'static,
    ) -> Result<u32, String> {
        let (tx, rx) = channel();
        on_own_thread(
            name,
            work,
            move |result| tx.send(result).expect("the test listens"),
            Err,
        );
        rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
    }

    #[test]
    fn the_result_of_the_work_is_handed_on() {
        assert_eq!(answer_of("fennecpace-test", || Ok(7)), Ok(7));
    }

    #[test]
    fn work_that_panics_still_answers() {
        assert_eq!(
            answer_of("fennecpace-test", || panic!("on purpose")),
            Err("it ended unexpectedly".to_owned())
        );
    }
}
