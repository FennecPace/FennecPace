//! Stopping the belt: the Stop intent, the gentle ramp, the machine's Stop, the ramp down to
//! the machine minimum, the latched Stop after a reconnect, and the levelling of the deck.

use super::*;

impl BeltController {
    pub(super) fn stop(&mut self, now: bool, fx: &mut Vec<Effect>) {
        // After a stop, confirming a reconnect must not speed the belt up again.
        self.gate.withdraw_speed();
        self.stop_wanted = true;
        self.stop_expired = false;
        // A Stop ramps at the user's pace, whatever a test was doing.
        self.probe_spacing(None);
        self.drop_speed_attempts();
        self.held.incline = None;
        // The exception to rule 3: a Stop asked for while the gate is closed is latched, so
        // it is carried out as soon as the link allows, without the confirmation.
        let latched = self.gate.state() != GateState::Open && self.gate.latch_stop();
        // The deck is set level after this stop only if the gate is open now. With the gate
        // closed the Stop is latched, and levelling is not part of that exception: no incline
        // is written before the user confirmed the reconnect. The confirmation offers it
        // instead, and only the user's answer arms it.
        self.level_armed = self.config.level_after_stop && self.gate.state() == GateState::Open;
        self.level_offer = self.config.level_after_stop && latched;
        if self.level_armed {
            // An incline still on its way to the machine is not sent after the Stop.
            self.incline_plan.cancel();
        }
        match self.stop {
            StopPhase::Commanded => return,
            StopPhase::FallbackRamp | StopPhase::AwaitingControl { .. } => {
                fx.push(Effect::StopOnConsole);
                return;
            }
            // A second Stop during the gentle ramp means "now".
            StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. } => {
                self.command_stop(fx);
                return;
            }
            // Asked again before the machine reported its speed: the machine's Stop needs no
            // speed and goes out now. A ramp does need it and keeps waiting.
            StopPhase::AwaitingReport { .. } => {
                if self.machine_stop_usable {
                    self.command_stop(fx);
                } else {
                    fx.push(Effect::StopOnConsole);
                }
                return;
            }
            StopPhase::None => {
                self.stop_retried = false;
                self.stop_repeats = 0;
            }
        }
        if self.gate.state() == GateState::Down {
            // Nothing can be sent. The Stop stays latched (after a first link); meanwhile only
            // the console or the safety key can stop the belt.
            self.speed_plan.cancel();
            fx.push(Effect::StopOnConsole);
            return;
        }
        // The ramp would wait for the answer to a Pause or Start still on its way, for seconds
        // on a machine that gives none. The machine's Stop does not wait. A Stop still on its way
        // belongs to a stop that is over: its late answer must not end this one.
        let blocked = self.stop_command.is_some()
            || self.pause_command.is_some()
            || self.start_command.is_some()
            || self.start_speed.is_some()
            || self.start_for_targets.is_some();
        let gentle = if now || blocked {
            None
        } else {
            self.gentle_goal()
        };
        match gentle {
            Some(goal) => {
                self.stop = StopPhase::GentleRamp { goal };
                self.speed_plan.request_now(goal);
            }
            None => self.command_stop(fx),
        }
    }

    /// The target the next speed step starts from. The ramp of a Stop does not start above the
    /// belt: a belt still speeding up to its target would go on doing so. That holds for every
    /// step of the gentle ramp and for the first step of the ramp down to the machine minimum.
    /// Once that ramp has written a step, a belt below it is slowing down faster than the ramp
    /// for a reason of its own, and [`Self::stop_step_raises`] ends the ramp.
    pub(super) fn ramp_target(&self) -> Option<Speed> {
        let target = self.follower.speed_target();
        let from_belt = match self.stop {
            StopPhase::GentleRamp { .. } => true,
            StopPhase::FallbackRamp => !self.fallback_written,
            _ => false,
        };
        let (true, Axis::Available(bounds)) = (from_belt, self.speed_axis) else {
            return target;
        };
        let goal = self
            .speed_plan
            .goal()
            .map(|goal| bounds.resolve(goal).target.speed());
        match (target, self.follower.measured_speed(), goal) {
            // A target that is the goal already is left to be found reached.
            (Some(target), Some(measured), Some(goal)) if measured < target && goal < target => {
                Some(measured)
            }
            // Nor does it start above a target the machine may hold, where it has left the
            // Stop or a step of this ramp unanswered.
            (None, Some(measured), _) => self.stop_ceiling.filter(|held| *held < measured),
            _ => target,
        }
    }

    /// The walking pace to ramp down to, if a gentle ramp is configured, possible and needed.
    pub(super) fn gentle_goal(&self) -> Option<Speed> {
        let gentle = self.config.gentle_stop?;
        let Axis::Available(bounds) = self.speed_axis else {
            return None;
        };
        if self.gate.state() != GateState::Open || !self.follower.belt_running() {
            return None;
        }
        let goal = bounds.resolve(gentle.walking_pace).target.speed();
        // What counts is the belt, not the target it is still speeding up to: a ramp down from
        // that target would make a slow belt faster first.
        let current = self
            .follower
            .measured_speed()
            .or(self.follower.speed_target())?;
        (current > goal).then_some(goal)
    }

    /// Sends the machine's Stop, or falls back if that is not possible (rule 8).
    pub(super) fn command_stop(&mut self, fx: &mut Vec<Effect>) {
        self.speed_plan.cancel();
        if self.machine_stop_usable
            && let Ok(id) = self.submit_safe(SafeCommand::Stop)
        {
            self.stop_command = Some(id);
            self.stop = StopPhase::Commanded;
            self.stop_from = self.follower.measured_speed();
            return;
        }
        self.fallback_stop(fx);
    }

    /// Rule 8 without a machine Stop: tell the user, and ramp down to the machine minimum as
    /// far as target writes are possible. The ramp obeys the gate like any other write; before
    /// the reconnect confirmation it runs only for a latched Stop, through the reduce-only
    /// path of the gate (the exception to rule 3).
    pub(super) fn fallback_stop(&mut self, fx: &mut Vec<Effect>) {
        fx.push(Effect::StopOnConsole);
        self.speed_plan.cancel();
        let latched = self.gate.stop_latched();
        let may_ramp = match self.gate.state() {
            GateState::Open => true,
            GateState::AwaitingConfirmation => latched,
            GateState::Down => false,
        };
        let Axis::Available(bounds) = self.speed_axis else {
            self.end_stop();
            return;
        };
        if !may_ramp {
            self.end_stop();
        } else if self.follower.belt_running() {
            self.stop = StopPhase::FallbackRamp;
            self.fallback_written = false;
            self.speed_plan.request_now(bounds.lowest().speed());
        } else if latched
            && self.follower.measured_speed().is_none()
            && !matches!(self.follower.motion(), Motion::Stopped | Motion::Paused)
        {
            // The ramp needs the belt speed, which the machine has not reported on this link
            // yet. The latched Stop waits for it.
            self.stop = StopPhase::AwaitingReport {
                blind_stop_in: None,
            };
        } else {
            self.end_stop();
        }
    }

    /// The stop is over, as far as the app can take it. Ends the latch with it, and so the
    /// exception to rule 3.
    pub(super) fn end_stop(&mut self) {
        self.stop = StopPhase::None;
        self.gate.release_stop();
    }

    /// A latched Stop after a reconnect: acts once the machine has said what the belt does.
    /// Returns whether anything changed.
    pub(super) fn resolve_latched_stop(
        &mut self,
        blind_stop_in: Option<Duration>,
        fx: &mut Vec<Effect>,
    ) -> bool {
        let standing = self.follower.motion() == Motion::Stopped
            || self.follower.measured_speed() == Some(Speed::ZERO);
        if standing {
            // The belt already stands: nothing is written.
            self.end_stop();
            return true;
        }
        if self.follower.measured_speed().is_some() {
            self.command_stop(fx);
            return true;
        }
        if blind_stop_in.is_some_and(|wait| wait.is_zero()) {
            // No report in time. The machine's Stop can only stop the belt, so it is sent
            // without knowing the speed; a speed target is not.
            self.stop = StopPhase::AwaitingReport {
                blind_stop_in: None,
            };
            if self.machine_stop_usable
                && let Ok(id) = self.submit_safe(SafeCommand::Stop)
            {
                self.stop_command = Some(id);
                self.stop = StopPhase::Commanded;
            }
            return true;
        }
        false
    }

    /// Whether a step of the ramp of a Stop would not slow the belt down: it lies above the
    /// target the machine holds or, where that is not known, above the belt speed it reports.
    /// A Stop writes no such step: its ramp is over then. The machine's lowest speed is the
    /// exception: there is nothing slower to ask for.
    pub(super) fn stop_step_raises(&self, bounds: &SpeedBounds, value: BoundedSpeed) -> bool {
        if !matches!(
            self.stop,
            StopPhase::GentleRamp { .. } | StopPhase::FallbackRamp
        ) || value.centi_kmh() == bounds.lowest().centi_kmh()
        {
            return false;
        }
        let held = self.follower.speed_target().or(self.stop_ceiling);
        let measured = self.follower.measured_speed();
        if held.is_some_and(|target| value.speed() > target) {
            return true;
        }
        // The gentle ramp may tell a belt that is slower than the walking pace that pace, if
        // it lies below the target the belt heads for. The ramp to the minimum only goes down.
        (held.is_none() || self.stop == StopPhase::FallbackRamp)
            && measured.is_some_and(|measured| value.speed() > measured)
    }

    /// Whether the deck is to be set level now: a Stop was asked for with the gate open, or
    /// the user confirmed the reconnect that offered the levelling after a latched Stop; the
    /// stop sequence is over; and the machine has confirmed or reported the stop or reports
    /// the belt standing. Never while a Stop is being carried out or is latched, and never
    /// with the gate closed.
    pub(super) fn level_due(&self) -> bool {
        self.level_armed
            && self.stop == StopPhase::None
            && !self.gate.stop_latched()
            && self.gate.state() == GateState::Open
            && (self.follower.motion() == Motion::Stopped
                || self.follower.measured_speed() == Some(Speed::ZERO))
    }

    /// Writes the incline target of a level deck, through the gate like every target (rule 3:
    /// a closed gate refuses it; there is no path around it for an incline). Returns whether a
    /// write was handed to the session. None is if the machine takes no incline target, or if
    /// the deck is level already as far as the machine has said.
    pub(super) fn level_deck(&mut self) -> bool {
        let Axis::Available(bounds) = self.incline_axis else {
            return false;
        };
        let level = bounds.level();
        if self.deck_is_level(level) {
            return false;
        }
        let ticket = self.follower.incline_ticket();
        // A refusal here means the link or the control permission went away in this very
        // input; the deck stays as it is and the loss is reported by its own effect.
        let Ok(id) = self.authorized(BeltWrite::Incline(level)) else {
            return false;
        };
        self.level_write = Some(PendingWrite {
            id,
            value: level,
            ticket,
        });
        self.incline_echo.wrote(i32::from(level.deci_percent()));
        true
    }

    /// Whether the deck is level already as far as the machine has said: it holds that
    /// target, or it holds no known target and reports that incline. Not after an incline
    /// target it left unanswered: the deck may be on its way there and still report the
    /// incline it leaves.
    pub(super) fn deck_is_level(&self, level: BoundedIncline) -> bool {
        let known = self
            .follower
            .incline_target()
            .or(self.follower.measured_incline());
        !self.follower.incline_uncertain() && known == Some(level.incline())
    }

    pub(super) fn speed_goal_reached(&mut self) {
        match self.stop {
            StopPhase::GentleRamp { goal } => {
                let remaining = self
                    .config
                    .gentle_stop
                    .map_or(Duration::ZERO, |gentle| gentle.settle_timeout);
                self.stop = StopPhase::GentleSettle { goal, remaining };
            }
            StopPhase::FallbackRamp => self.end_stop(),
            StopPhase::None
            | StopPhase::GentleSettle { .. }
            | StopPhase::Commanded
            | StopPhase::AwaitingControl { .. }
            | StopPhase::AwaitingReport { .. } => {}
        }
    }

    /// The speed plan ended without reaching its goal. A stop that was using it carries on
    /// without the ramp.
    pub(super) fn speed_plan_failed(&mut self, fx: &mut Vec<Effect>) {
        match self.stop {
            StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. } => self.command_stop(fx),
            StopPhase::FallbackRamp => self.end_stop(),
            StopPhase::None
            | StopPhase::Commanded
            | StopPhase::AwaitingControl { .. }
            | StopPhase::AwaitingReport { .. } => {}
        }
    }
}
