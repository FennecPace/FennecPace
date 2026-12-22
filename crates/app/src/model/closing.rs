//! Closing the app: the window, and leaving without a question.
//!
//! # Closing the window
//!
//! The window never closes by itself during a run. [`UiIntent::CloseRequested`] with no run
//! open closes at once. During a run (free run or workout, running or paused, with or without
//! a sheet open) it opens the close sheet instead:
//!
//! - Cancel returns to the run; nothing changed.
//! - Confirm ends the run exactly as the Stop button would ([`UiIntent::Stop`]) and keeps the
//!   window open, with Stop on screen, until the stop sequence has finished: the belt stands,
//!   or the app has done all it can (ramped to the machine minimum on a machine it cannot
//!   stop). Then the run is saved and the window closes.
//! - If nothing can be sent (the link is down, or the machine takes no Stop and no speed from
//!   the app) the sheet says that the belt keeps its speed, and closing takes a second,
//!   explicit confirmation. If the link drops during the stop sequence the sheet comes back
//!   and one more confirmation closes; if the link returns first, the stop sequence and the
//!   close carry on. The window never closes silently because the link is gone.
//! - If the latched Stop of an interrupted close expires, the sheet starts over: the user
//!   asked to stop the belt, that did not happen, so they are asked again.
//! - A second close request while the stop sequence runs is ignored: it does not skip it.
//! - The wait is bounded: [`CLOSE_WAIT_MARGIN`] plus the time the configured ramp needs from
//!   the belt speed at the confirmation down to zero. After it the run is saved and the window
//!   closes with [`CloseOutcome::TimedOut`] recorded. The same happens when a Stop that could
//!   write nothing expires during the wait.
//!
//! # Leaving without a question
//!
//! A phone ends the app without asking (the app swiped out of the list of recent apps).
//! [`UiIntent::LeaveUnattended`] is the close for that: nobody can answer a sheet, so leaving
//! counts as holding Stop.
//!
//! - With no run open it closes at once.
//! - During a run it stops the belt as the Stop button does (gentle ramp, then the machine's
//!   Stop), saves the run and closes.
//! - The system grants little time, so the whole wait is at most [`LEAVE_WAIT`]. When
//!   [`LEAVE_HURRY`] of it is over and the belt is still being slowed, the machine's Stop goes
//!   out without the rest of the ramp.
//! - With the link down the Stop is latched as ever and carried out if the link returns within
//!   the wait. Otherwise the belt keeps its speed ([`CloseOutcome::NothingSent`]).
//!
//! [`App::close_outcome`] records how the window came to close. A kill by the operating system
//! cannot be intercepted: the belt then keeps whatever the console says.

use std::time::Duration;

use fennecpace_core::control::belt::{Intent, StopState};
use fennecpace_core::units::Speed;

use super::App;

/// The fixed part of the longest wait for the stop sequence of a confirmed close. The time the
/// configured ramp needs from the belt speed at the confirmation down to zero is added to it.
///
/// It covers what the stop sequence can wait for besides the ramp: the belt settling at
/// walking pace (10 s), an unanswered Stop (5 s) and an unanswered ramp step (5 s), with room
/// to spare. The sequence ends by itself well inside it; the limit is there so that the window
/// cannot stay open for ever.
pub const CLOSE_WAIT_MARGIN: Duration = Duration::from_secs(60);

/// The longest wait for the stop sequence when the app is left without a question
/// ([`UiIntent::LeaveUnattended`]). The phone's main thread waits meanwhile, and Android gives
/// a service 20 s before it counts the app as hung and ends it: the stop has to be out, the
/// run saved and the link closed before that.
pub const LEAVE_WAIT: Duration = Duration::from_secs(15);

/// When, within [`LEAVE_WAIT`], the rest of the gentle ramp is skipped.
pub const LEAVE_HURRY: Duration = Duration::from_secs(11);

/// How the window came to close. See [`App::close_outcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloseOutcome {
    /// No run was open.
    NoRun,
    /// The run was ended and the stop sequence finished: the machine confirmed the stop or
    /// reports the belt standing.
    BeltStopped,
    /// The app cannot stop this machine. The belt was slowed as far as the app can; the user
    /// was told to stop it on the console.
    SlowedOnly,
    /// The stop sequence did not finish within the wait. The belt may still be moving.
    TimedOut,
    /// Nothing could be sent, and the user confirmed twice or left without being asked. The
    /// belt keeps its speed.
    NothingSent,
}

/// Where a close request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Closing {
    /// Nobody asked.
    No,
    /// The close sheet is open. `acknowledged`: the user confirmed once while nothing could be
    /// sent; one more confirmation closes.
    Asking { acknowledged: bool },
    /// Confirmed: the stop sequence runs, the window closes after it or after `limit`.
    Stopping { waited: Duration, limit: Duration },
    /// Confirmed, but the stop sequence was cut off: nothing can be sent any more. The sheet
    /// is open again and one more confirmation closes. If the belt can be reached again the
    /// stop sequence, and the wait for it, carry on.
    Interrupted,
    /// The window may close.
    Done(CloseOutcome),
}

/// A close nobody can be asked about, under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Leaving {
    pub(super) waited: Duration,
    /// The rest of the ramp was skipped.
    pub(super) hurried: bool,
    /// The belt could be reached at some moment of the wait.
    pub(super) reached: bool,
}

impl App {
    /// How the window came to close, once it may: `None` while it has to stay open. The final
    /// state of a close during a run is recorded here.
    #[must_use]
    pub const fn close_outcome(&self) -> Option<CloseOutcome> {
        match self.closing {
            Closing::Done(outcome) => Some(outcome),
            Closing::No
            | Closing::Asking { .. }
            | Closing::Stopping { .. }
            | Closing::Interrupted => None,
        }
    }

    pub(super) fn close_requested(&mut self) {
        match self.closing {
            Closing::No if self.run.is_some() => {
                self.closing = Closing::Asking {
                    acknowledged: false,
                };
            }
            Closing::No => self.closing = Closing::Done(CloseOutcome::NoRun),
            // A second request changes nothing: it neither answers the sheet nor skips the
            // stop sequence.
            Closing::Asking { .. }
            | Closing::Stopping { .. }
            | Closing::Interrupted
            | Closing::Done(_) => {}
        }
    }

    /// Back to the run. Not once the stop sequence runs: a stop is not taken back.
    pub(super) fn cancel_close(&mut self) {
        if matches!(self.closing, Closing::Asking { .. } | Closing::Interrupted) {
            self.closing = Closing::No;
        }
    }

    /// Stops the belt. A stop already under way is left alone: a second Stop would cut its
    /// ramp short.
    fn stop_unless_under_way(&mut self) {
        let under_way = self.run.as_ref().is_some_and(|run| run.stopping)
            && self.belt.stop_state() != StopState::Idle;
        if !under_way {
            self.stop_belt();
        }
    }

    pub(super) fn confirm_close(&mut self) {
        let acknowledged = match self.closing {
            Closing::Asking { acknowledged } => acknowledged,
            Closing::Interrupted => true,
            Closing::No | Closing::Stopping { .. } | Closing::Done(_) => return,
        };
        if self.belt.can_stop_or_slow() {
            let limit = self.close_wait_limit();
            self.stop_unless_under_way();
            self.closing = Closing::Stopping {
                waited: Duration::ZERO,
                limit,
            };
        } else if acknowledged {
            // Nothing can be sent and the user said twice that they know.
            self.closing = Closing::Done(CloseOutcome::NothingSent);
            self.finish_run(true);
        } else {
            self.closing = Closing::Asking { acknowledged: true };
        }
    }

    /// The app goes away and nobody can be asked: see "Leaving without a question" above.
    pub(super) fn leave_unattended(&mut self) {
        if self.leaving.is_some() || matches!(self.closing, Closing::Done(_)) {
            return;
        }
        if self.run.is_none() {
            self.closing = Closing::Done(CloseOutcome::NoRun);
            return;
        }
        self.stop_unless_under_way();
        self.closing = Closing::Stopping {
            waited: Duration::ZERO,
            limit: LEAVE_WAIT,
        };
        self.leaving = Some(Leaving {
            waited: Duration::ZERO,
            hurried: false,
            reached: false,
        });
    }

    /// Moves an unattended close on after every input.
    fn settle_leaving(&mut self, mut leaving: Leaving) {
        let reachable = self.belt.can_stop_or_slow();
        leaving.reached |= reachable;
        if self.run.is_none() {
            self.closing = Closing::Done(CloseOutcome::BeltStopped);
        } else if leaving.waited >= LEAVE_WAIT {
            self.finish_run(true);
            self.closing = Closing::Done(if leaving.reached {
                CloseOutcome::TimedOut
            } else {
                CloseOutcome::NothingSent
            });
        } else if reachable && self.belt.stop_state() == StopState::Idle {
            // The app has done what it can and the belt still moves.
            self.finish_run(true);
            self.closing = Closing::Done(CloseOutcome::SlowedOnly);
        } else if reachable && !leaving.hurried && leaving.waited >= LEAVE_HURRY {
            leaving.hurried = true;
            self.intent_to_belt(Intent::StopNow);
        }
        self.leaving = Some(leaving);
    }

    /// The longest wait for the stop sequence of a close: [`CLOSE_WAIT_MARGIN`] plus the time
    /// the configured ramp needs from the belt speed now (the speed cap, if the machine has
    /// not reported one) down to zero.
    fn close_wait_limit(&self) -> Duration {
        let speed = self
            .belt
            .machine()
            .measured_speed()
            .map_or(self.settings.cap_speed, Speed::centi_kmh);
        // The ramp makes one step of `ramp_rate` per second.
        let ramp = u64::from(speed).div_ceil(u64::from(self.live_ramp_rate()));
        CLOSE_WAIT_MARGIN.saturating_add(Duration::from_secs(ramp))
    }

    /// Moves a close request on after every input.
    pub(super) fn settle_close(&mut self) {
        if let (Some(leaving), Closing::Stopping { .. }) = (self.leaving, self.closing) {
            self.settle_leaving(leaving);
            return;
        }
        match self.closing {
            Closing::No | Closing::Done(_) => {}
            // The run ended another way while the sheet was open; the user may close again.
            Closing::Asking { .. } if self.run.is_none() => self.closing = Closing::No,
            // The belt can be reached again: closing goes through the stop sequence after all.
            Closing::Asking { acknowledged: true } if self.belt.can_stop_or_slow() => {
                self.closing = Closing::Asking {
                    acknowledged: false,
                };
            }
            Closing::Asking { .. } => {}
            // The latched Stop expired: the belt was not stopped and will not be by itself.
            // The question starts over.
            Closing::Interrupted if self.belt.stop_expired() => {
                self.closing = Closing::Asking {
                    acknowledged: false,
                };
            }
            // The stop was carried out after all (the belt controller latched it).
            Closing::Interrupted if self.run.is_none() => {
                self.closing = Closing::Done(CloseOutcome::BeltStopped);
            }
            Closing::Interrupted if self.belt.can_stop_or_slow() => {
                self.closing = Closing::Stopping {
                    waited: Duration::ZERO,
                    limit: self.close_wait_limit(),
                };
            }
            Closing::Interrupted => {}
            Closing::Stopping { waited, limit } => {
                if self.run.is_none() {
                    self.closing = Closing::Done(CloseOutcome::BeltStopped);
                } else if self.belt.stop_expired() {
                    // The Stop waited its minute with the link up and nothing to write.
                    self.finish_run(true);
                    self.closing = Closing::Done(CloseOutcome::TimedOut);
                } else if !self.belt.can_stop_or_slow() {
                    // The link dropped during the stop sequence: nothing more can be sent.
                    // Not closed silently, however long it takes; the sheet asks again.
                    self.closing = Closing::Interrupted;
                } else if self.belt.stop_state() == StopState::Idle {
                    // The app has done what it can and the belt still moves: only the console
                    // can stop it, and the notice says so.
                    self.finish_run(true);
                    self.closing = Closing::Done(CloseOutcome::SlowedOnly);
                } else if waited >= limit {
                    self.finish_run(true);
                    self.closing = Closing::Done(CloseOutcome::TimedOut);
                }
            }
        }
    }
}
