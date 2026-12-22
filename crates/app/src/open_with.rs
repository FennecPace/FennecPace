//! Workout files handed to the app from outside: the phone's "Open with" or "Share" on a
//! `*.fpworkouts` file in a file manager, a chat or a mail app.
//!
//! Such a file takes the same way as one picked with "Import workouts": the platform copies
//! it into the app's own storage with the picker's size limit and hands over a [`Picked`];
//! the model asks the driver to read and check it exactly as a picked file
//! ([`crate::driver`], `share::open`), and the import sheet asks the user before anything is
//! stored. What differs is only the start: nobody tapped "Import workouts", so the model
//! first decides whether a file may be offered now (see `ShareIntent::Opened` in
//! [`crate::model::workout_share`]): not during a run, not over another import, and only a
//! file whose name says it is a workout file.
//!
//! A run file (`*.fprun`, [`crate::run_file`]) takes the same door; the model tells it apart
//! by its name and reads it as "Import run" does.
//!
//! A file can arrive before the controller exists (the file started the app): the [`Door`]
//! keeps it until [`Door::attach`] gives it somewhere to go. One file waits at most; a later
//! one replaces it, and the copy of the one replaced is removed.
//!
//! The file and its name are untrusted. Nothing here reads the file; the name is only shown
//! and compared with the workout file's extension.

use std::fs;

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::mpsc::error::SendError;

use crate::backup::pick::Picked;
use crate::driver::Message;
use crate::model::UiIntent;
use crate::model::workout_share::ShareIntent;

/// Hands a workout file that reached the app from outside to the controller, from any thread.
#[derive(Debug, Clone)]
pub struct WorkoutFileOpener {
    pub(crate) messages: UnboundedSender<Message>,
}

impl WorkoutFileOpener {
    /// Hands `picked` over. If the controller is gone, a copy it names is removed.
    pub fn open(&self, picked: Picked) {
        let message = Message::Ui(UiIntent::WorkoutShare(ShareIntent::Opened(picked)));
        if let Err(SendError(Message::Ui(UiIntent::WorkoutShare(ShareIntent::Opened(picked))))) =
            self.messages.send(message)
        {
            discard(picked);
        }
    }
}

/// Removes the copy `picked` names, if it is a copy made for the app. Anything else is left.
pub fn discard(picked: Picked) {
    if let Picked::File(file) = picked
        && file.copy
    {
        let _ = fs::remove_file(file.path);
    }
}

/// Where what comes from outside goes: the controller once there is one.
pub type Sink<T> = Box<dyn Fn(T) + Send>;

/// The way to the controller once there is one, and the one thing (a file, a transfer link)
/// that came before it.
pub struct Door<T> {
    sink: Option<Sink<T>>,
    waiting: Option<T>,
    let_go: fn(T),
}

impl<T> std::fmt::Debug for Door<T> {
    /// Never what waits: a link holds the user's data.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Door")
            .field("attached", &self.sink.is_some())
            .field("waiting", &self.waiting.is_some())
            .finish_non_exhaustive()
    }
}

impl<T> Door<T> {
    /// No controller yet, nothing waiting. `let_go` gets what waited in vain ([`discard`] for
    /// a file).
    #[must_use]
    pub const fn new(let_go: fn(T)) -> Self {
        Self {
            sink: None,
            waiting: None,
            let_go,
        }
    }

    /// Everything goes to `sink` from now on; what waited goes there at once.
    pub fn attach(&mut self, sink: Sink<T>) {
        if let Some(item) = self.waiting.take() {
            sink(item);
        }
        self.sink = Some(sink);
    }

    /// The controller is going away: what waits is let go, and what comes now waits for the
    /// next controller.
    pub fn detach(&mut self) {
        self.sink = None;
        if let Some(item) = self.waiting.take() {
            (self.let_go)(item);
        }
    }

    /// Something arrived: to the controller, or it waits (replacing what waited).
    pub fn arrived(&mut self, item: T) {
        match &self.sink {
            Some(sink) => sink(item),
            None => {
                if let Some(older) = self.waiting.replace(item) {
                    (self.let_go)(older);
                }
            }
        }
    }

    /// Whether something waits for a controller.
    #[must_use]
    pub const fn waiting(&self) -> bool {
        self.waiting.is_some()
    }
}

#[cfg(test)]
mod tests;
