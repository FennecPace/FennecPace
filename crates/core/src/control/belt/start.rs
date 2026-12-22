//! Starting, pausing and resetting the machine: the intents, the lowest speed that gets a
//! belt moving, and Start as the last resort for refused targets.

use super::*;

impl BeltController {
    pub(super) fn start(&mut self, fx: &mut Vec<Effect>) {
        if self.pause == PauseState::TimerOnly {
            if !self.belt_halted() {
                self.release_timer(fx);
                return;
            }
            // The belt came to stand after all: it has to be started like any other.
            self.follower.paused_unconfirmed();
        }
        if self.stop_state() != StopState::Idle {
            fx.push(Effect::NotWritten {
                intent: Intent::Start,
                reason: Refusal::Stopping,
            });
            return;
        }
        // The belt is to run again: the deck is not moved for a stop that is over, and
        // moving it is not offered any more either.
        self.level_armed = false;
        self.level_offer = false;
        self.stop_wanted = false;
        if self.start_command.is_some() || self.start_speed.is_some() {
            return;
        }
        if self.config.habits.start.speed_first() && self.start_with_speed(fx) {
            self.start_retry = StartRetry::Unused;
            return;
        }
        if !self.machine_start_usable {
            self.start_on_console(fx);
            return;
        }
        // Starting moves the belt, so it passes the gate like a target (rule 3).
        match self.gate.authorize(BeltWrite::Start) {
            Ok(write) => match self.submit_write(write) {
                Ok(id) => {
                    self.start_command = Some(id);
                    self.start_overruled = false;
                    self.start_kick = self.kick_delay();
                    self.start_retry = StartRetry::Unused;
                }
                Err(_) => self.start_on_console(fx),
            },
            Err(closed) => fx.push(Effect::NotWritten {
                intent: Intent::Start,
                reason: Refusal::Gate(closed),
            }),
        }
    }

    /// The user has to start the belt. A pause that held the timer only is over with that: the
    /// machine need not say when its belt runs again, so nothing else would release the timer.
    pub(super) fn start_on_console(&mut self, fx: &mut Vec<Effect>) {
        if self.pause == PauseState::TimerOnly {
            self.release_timer(fx);
        }
        fx.push(Effect::StartOnConsole);
    }

    pub(super) fn release_timer(&mut self, fx: &mut Vec<Effect>) {
        self.pause = PauseState::None;
        fx.push(Effect::PlanTimer(PlanTimer::Run));
    }

    /// Whether the belt stands for all the app can tell: the machine says so, or it has stopped
    /// reporting the speed of a belt it reported before.
    pub(super) fn belt_halted(&self) -> bool {
        self.belt_stands()
            || (self.follower.measured_speed().is_some() && self.since_speed >= SPEED_STALE_AFTER)
    }

    /// How long after a Start the lowest speed is due if the belt still stands.
    pub(super) const fn kick_delay(&self) -> Option<Duration> {
        match self.config.habits.start {
            StartWay::Unknown => Some(START_KICK_AFTER),
            // As soon as Start is answered: nothing is written while it is in flight.
            StartWay::StartThenSpeed => Some(Duration::ZERO),
            StartWay::Start | StartWay::Speed | StartWay::SpeedThenStart => None,
        }
    }

    /// Writes the lowest speed to a standing belt to start it ([`StartWay`]). Returns whether it
    /// was handed over; if not, nothing was written.
    pub(super) fn start_with_speed(&mut self, fx: &mut Vec<Effect>) -> bool {
        let Axis::Available(bounds) = self.speed_axis else {
            return false;
        };
        if !self.belt_stands() || !self.session_idle() {
            return false;
        }
        let Some(write) = self.write_lowest_speed(bounds) else {
            return false;
        };
        self.start_speed = Some(write);
        self.start_overruled = false;
        self.start_kick = None;
        fx.push(Effect::Adapted(Adaptation::LowestSpeedToStart(
            write.value.speed(),
        )));
        true
    }

    /// Hands the machine's lowest speed to the session, through the gate like every target.
    /// `None` if the gate or the session did not take it: nothing was written.
    pub(super) fn write_lowest_speed(
        &mut self,
        bounds: SpeedBounds,
    ) -> Option<PendingWrite<BoundedSpeed>> {
        let value = bounds.lowest();
        let ticket = self.follower.speed_ticket();
        let id = self.authorized(BeltWrite::Speed(value)).ok()?;
        self.speed_echo.wrote(i32::from(value.centi_kmh()));
        Some(PendingWrite { id, value, ticket })
    }

    pub(super) fn reset(&mut self, fx: &mut Vec<Effect>) {
        let idle = self.stop_state() == StopState::Idle
            && self.gate.state() == GateState::Open
            && self.session_idle();
        let reason = if !idle || !self.belt_stands() {
            Refusal::NotStanding
        } else {
            match self.submit_safe(SafeCommand::Reset) {
                Ok(id) => {
                    self.reset_command = Some(id);
                    return;
                }
                Err(error) => Refusal::Session(error),
            }
        };
        fx.push(Effect::NotWritten {
            intent: Intent::Reset,
            reason,
        });
    }

    pub(super) fn pause(&mut self, fx: &mut Vec<Effect>) {
        fx.push(Effect::PlanTimer(PlanTimer::Hold));
        if self.pause != PauseState::None || self.stop != StopPhase::None {
            return;
        }
        // Whatever happens next, the app stops speeding the belt up.
        self.speed_plan.cancel();
        // Nor does a paused run carry on by itself when the link comes back.
        self.gate.ask_first();
        self.drop_speed_attempts();
        // Nor does a Start still on its way release the timer again, however it ends.
        self.start_command = None;
        self.start_speed = None;
        if self.machine_stop_usable
            && self.config.habits.pause
            && let Ok(id) = self.submit_safe(SafeCommand::Pause)
        {
            self.pause_command = Some(id);
            self.pause_ticket = Some(self.follower.speed_ticket());
            self.pause = PauseState::Requested;
            return;
        }
        self.pause = PauseState::TimerOnly;
        fx.push(Effect::PauseHoldsTimerOnly);
    }

    /// The last resort for a machine that refuses speed targets while its belt runs: Start or
    /// Resume, once per link. Never to a belt that is not known to run, and never during a
    /// Stop. Returns whether it was sent.
    pub(super) fn start_for_targets(&mut self, fx: &mut Vec<Effect>) -> bool {
        if !self.start_for_targets_due || !self.may_command() {
            return false;
        }
        self.start_for_targets_due = false;
        // A belt that slows down while it refuses speeds is being stopped at the machine, whose
        // report of it may be late or never come.
        let slowing = closer(Speed::ZERO, self.refused_at, self.follower.measured_speed());
        if self.stop != StopPhase::None || !self.follower.belt_running() || slowing {
            return false;
        }
        let Ok(id) = self.authorized(BeltWrite::Start) else {
            return false;
        };
        self.start_for_targets_used = true;
        self.start_for_targets = Some(id);
        fx.push(Effect::Adapted(Adaptation::StartForTargets));
        true
    }

    /// The belt still stands a while after the app's Start: writes the machine's lowest speed,
    /// once. Returns whether it was written.
    pub(super) fn kick_after_start(&mut self, fx: &mut Vec<Effect>) -> bool {
        if self.follower.belt_moving() {
            self.start_kick = None;
        }
        if self.start_kick != Some(Duration::ZERO) {
            return false;
        }
        // The confirmed Start made the last speed worthless. A belt that reported one a moment
        // ago may still be coasting: its next report tells.
        if self.follower.measured_speed().is_none() && self.since_speed < SPEED_STALE_AFTER {
            return false;
        }
        self.start_kick = None;
        let Axis::Available(bounds) = self.speed_axis else {
            return false;
        };
        if self.stop != StopPhase::None
            || matches!(self.follower.motion(), Motion::Stopped | Motion::Paused)
        {
            return false;
        }
        let Some(write) = self.write_lowest_speed(bounds) else {
            return false;
        };
        self.start_kick_write = Some(write);
        fx.push(Effect::Adapted(Adaptation::LowestSpeedAfterStart(
            write.value.speed(),
        )));
        true
    }
}
