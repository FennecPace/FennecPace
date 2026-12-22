//! What became of a command: the answers to targets, Start, Stop and Pause, and what is
//! tried before a failure is surfaced.

use super::*;

impl BeltController {
    /// The answer to [`Self::start_with_speed`].
    pub(super) fn start_speed_finished(
        &mut self,
        write: PendingWrite<BoundedSpeed>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            self.follower.speed_accepted(write.ticket, write.value);
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.speed_refused = true;
            self.refresh_axes();
            fx.push(Effect::CommandFailed {
                command: BeltCommand::Speed(write.value.speed()),
                outcome,
            });
            self.start_on_console(fx);
            return;
        }
        if outcome.is_success()
            && self.config.habits.start == StartWay::SpeedThenStart
            && self.machine_start_usable
            && !self.start_overruled
            && self.stop_state() == StopState::Idle
            && let Ok(id) = self.authorized(BeltWrite::Start)
        {
            self.start_command = Some(id);
            return;
        }
        self.start_finished(outcome, fx);
    }

    pub(super) fn on_finished(
        &mut self,
        id: CommandId,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        let target = [
            self.speed_write.map(|write| write.id),
            self.start_kick_write.map(|write| write.id),
            self.start_speed.map(|write| write.id),
            self.incline_write.map(|write| write.id),
            self.level_write.map(|write| write.id),
        ]
        .contains(&Some(id));
        if target {
            // The spacing counts from the answer.
            self.target_wait = self.config.habits.spacing;
        }
        if let Some(write) = self.speed_write.take_if(|write| write.id == id) {
            self.speed_finished(write, outcome, fx);
        } else if let Some(write) = self.incline_write.take_if(|write| write.id == id) {
            self.incline_finished(write, outcome, fx);
        } else if let Some(write) = self.level_write.take_if(|write| write.id == id) {
            self.level_finished(write, outcome, fx);
        } else if self
            .stop_command
            .take_if(|command| *command == id)
            .is_some()
        {
            self.stop_finished(outcome, fx);
        } else if self
            .pause_command
            .take_if(|command| *command == id)
            .is_some()
        {
            self.pause_finished(outcome, fx);
        } else if self
            .start_command
            .take_if(|command| *command == id)
            .is_some()
        {
            self.start_finished(outcome, fx);
        } else if self
            .start_for_targets
            .take_if(|command| *command == id)
            .is_some()
        {
            // Only the speed target that follows tells whether it helped.
            fx.push(Effect::Adapted(Adaptation::StartForTargetsEnded(outcome)));
        } else if let Some(write) = self.start_speed.take_if(|write| write.id == id) {
            self.start_speed_finished(write, outcome, fx);
        } else if self
            .reset_command
            .take_if(|command| *command == id)
            .is_some()
        {
            if !outcome.is_success() {
                fx.push(Effect::CommandFailed {
                    command: BeltCommand::Reset,
                    outcome,
                });
            }
        } else if let Some(write) = self.start_kick_write.take_if(|write| write.id == id) {
            fx.push(Effect::Adapted(Adaptation::LowestSpeedEnded(outcome)));
            if outcome.is_success() {
                self.follower.speed_accepted(write.ticket, write.value);
                return;
            }
            if matches!(
                outcome,
                CommandOutcome::Timeout
                    | CommandOutcome::Overtaken
                    | CommandOutcome::AttError(_)
                    | CommandOutcome::WriteFailed
            ) {
                // Whether the machine took it is not known, so neither is the target it holds:
                // the next step starts from the belt speed it reports.
                self.follower.speed_unanswered(write.ticket);
            }
            if outcome == CommandOutcome::OpCodeNotSupported {
                // As for every other speed write: the machine takes no speed targets, and a
                // goal that waited for the belt is not dropped in silence (rule 7).
                fx.push(Effect::CommandFailed {
                    command: BeltCommand::Speed(write.value.speed()),
                    outcome,
                });
                self.speed_refused = true;
                self.refresh_axes();
            }
            if !matches!(
                outcome,
                CommandOutcome::Timeout | CommandOutcome::Overtaken | CommandOutcome::LinkLost
            ) {
                fx.push(Effect::StartOnConsole);
            }
        }
        // Anything else is a Request Control. What it led to is reported by `Ready`, by
        // `ControlChanged`, and by `give_up_on_control` if the user asked for it in vain.
    }

    pub(super) fn speed_finished(
        &mut self,
        write: PendingWrite<BoundedSpeed>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            // If the console changed the speed meanwhile, the machine's value stands and the
            // plan is already dropped (rule 4).
            if self.follower.speed_accepted(write.ticket, write.value) {
                self.speed_plan.accepted();
            }
            self.forget_speed_trouble();
            return;
        }
        if outcome == CommandOutcome::Overtaken || self.speed_goal_stays(write, outcome, fx) {
            // A Stop went ahead and has dropped the goal already, or the goal is still pursued.
            return;
        }
        // Rule 7: surfaced, and the goal is dropped so the view falls back to what the machine
        // last accepted.
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Speed(write.value.speed()),
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            // `on_link_down` follows and records the goal as the reconnect proposal.
            self.lost_write.0 = Some(write.value.speed());
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.speed_refused = true;
            self.refresh_axes();
        }
        self.speed_plan.cancel();
        self.drop_speed_attempts();
        self.forget_speed_trouble();
        self.speed_plan_failed(fx);
    }

    /// A speed target was not confirmed. Returns whether its goal is pursued all the same, see
    /// the [module documentation](super) for what is tried.
    pub(super) fn speed_goal_stays(
        &mut self,
        write: PendingWrite<BoundedSpeed>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) -> bool {
        let command = BeltCommand::Speed(write.value.speed());
        match outcome {
            CommandOutcome::Timeout | CommandOutcome::AttError(_) | CommandOutcome::WriteFailed => {
                if self.speed_echoed && self.follower.speed_accepted(write.ticket, write.value) {
                    // It announced the target instead of answering.
                    self.speed_plan.accepted();
                    self.forget_speed_trouble();
                    return true;
                }
                // A gentle stop does not wait for a machine that does not answer.
                if !matches!(self.stop, StopPhase::None | StopPhase::FallbackRamp) {
                    return false;
                }
                let measured = self.follower.measured_speed();
                if closer(write.value.speed(), self.unanswered_from, measured) {
                    self.unanswered = 0;
                }
                if self.unanswered == 0 {
                    self.unanswered_from = measured;
                }
                self.unanswered = self.unanswered.saturating_add(1);
                if self.unanswered > UNANSWERED_LIMIT {
                    return false;
                }
                fx.push(Effect::Adapted(Adaptation::Unanswered {
                    command,
                    outcome,
                    measured,
                }));
                self.follower.speed_unanswered(write.ticket);
                if self.stop == StopPhase::FallbackRamp {
                    // The machine holds this target or the one before it: the ramp goes on
                    // from the lower of the two, never back up to the belt.
                    let written = write.value.speed();
                    self.stop_ceiling =
                        Some(self.stop_ceiling.map_or(written, |held| held.min(written)));
                }
                self.speed_plan.accepted();
                true
            }
            CommandOutcome::InvalidParameter if self.speed_grid == SpeedGrid::Exact => {
                self.speed_grid = SpeedGrid::Increment;
                self.refresh_axes();
                fx.push(Effect::Adapted(Adaptation::SpeedOnIncrement(
                    write.value.speed(),
                )));
                true
            }
            CommandOutcome::ControlNotPermitted
            | CommandOutcome::OperationFailed
            | CommandOutcome::UnknownResult(_)
                if self.stop == StopPhase::None && self.speed_plan.goal().is_some() =>
            {
                match self.refusals {
                    Refusals::None => {
                        self.refusals = Refusals::AskedForControl;
                        self.refused_at = self.follower.measured_speed();
                        if outcome != CommandOutcome::ControlNotPermitted {
                            // For "not permitted" the session asks by itself.
                            let _asked = self.submit_safe(SafeCommand::RequestControl);
                        }
                        fx.push(Effect::Adapted(Adaptation::AskedForControl {
                            command,
                            outcome,
                        }));
                    }
                    Refusals::AskedForControl
                        if self.machine_start_usable
                            && !self.start_for_targets_used
                            && self.follower.belt_running() =>
                    {
                        self.refusals = Refusals::Started;
                        self.start_for_targets_due = true;
                    }
                    Refusals::AskedForControl | Refusals::Started => return false,
                }
                // The next try waits as long as a ramp step.
                self.speed_plan.accepted();
                true
            }
            _ => false,
        }
    }

    pub(super) fn incline_finished(
        &mut self,
        write: PendingWrite<BoundedIncline>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            self.follower.incline_accepted(write.ticket, write.value);
            self.unanswered_incline = 0;
            self.incline_refused_once = false;
            return;
        }
        if outcome == CommandOutcome::Overtaken {
            // A Stop went ahead. Whether the machine took the target is not known, so neither
            // is where the deck is heading.
            self.follower.incline_unanswered(write.ticket);
            return;
        }
        if self.incline_goal_stays(write, outcome, fx) {
            return;
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Incline(write.value.incline()),
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            self.lost_write.1 = Some(write.value.incline());
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.incline_refused = true;
            self.refresh_axes();
        }
        self.incline_plan.cancel();
    }

    /// An incline target was not confirmed. Returns whether that is no failure, or not yet one.
    pub(super) fn incline_goal_stays(
        &mut self,
        write: PendingWrite<BoundedIncline>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) -> bool {
        let command = BeltCommand::Incline(write.value.incline());
        match outcome {
            CommandOutcome::Timeout | CommandOutcome::AttError(_) | CommandOutcome::WriteFailed => {
                let measured = self.follower.measured_incline();
                if self.unanswered_incline == 0 {
                    self.unanswered_incline_from = measured;
                }
                self.unanswered_incline = self.unanswered_incline.saturating_add(1);
                let gap =
                    |incline: Incline| incline.deci_percent().abs_diff(write.value.deci_percent());
                let obeyed = self.incline_echoed
                    || match (self.unanswered_incline_from, measured) {
                        (_, Some(now)) if gap(now) == 0 => true,
                        (Some(from), Some(now)) => gap(now) < gap(from),
                        _ => false,
                    };
                if obeyed {
                    // The deck is on its way, or the machine announced the target.
                    self.follower.incline_accepted(write.ticket, write.value);
                    self.unanswered_incline = 0;
                } else {
                    // Whether the machine took it is not known, so neither is the target it
                    // holds: the old one is not shown or relied on any more.
                    self.follower.incline_unanswered(write.ticket);
                    if self.unanswered_incline >= UNANSWERED_INCLINE_LIMIT {
                        return false;
                    }
                    // The next try waits, as a speed target waits a ramp step.
                    self.incline_plan.retry_later();
                }
                fx.push(Effect::Adapted(Adaptation::Unanswered {
                    command,
                    outcome,
                    measured: self.follower.measured_speed(),
                }));
                true
            }
            CommandOutcome::ControlNotPermitted
                if !self.incline_refused_once && self.incline_plan.goal().is_some() =>
            {
                self.incline_refused_once = true;
                fx.push(Effect::Adapted(Adaptation::AskedForControl {
                    command,
                    outcome,
                }));
                true
            }
            _ => false,
        }
    }

    /// The answer to the incline write that sets the deck level after a Stop. A failure is
    /// reported for the log and has no other consequence: it is not a failed command of the
    /// user's (the stop is done), it is not tried again, and it is not taken as "this machine
    /// has no incline control", because an answer given while stopped says nothing certain
    /// about a running machine.
    pub(super) fn level_finished(
        &mut self,
        write: PendingWrite<BoundedIncline>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            self.follower.incline_accepted(write.ticket, write.value);
        } else {
            if matches!(
                outcome,
                CommandOutcome::Timeout
                    | CommandOutcome::Overtaken
                    | CommandOutcome::AttError(_)
                    | CommandOutcome::WriteFailed
            ) {
                // The machine may have taken it all the same: the incline from before the Stop
                // is not shown or relied on any more.
                self.follower.incline_unanswered(write.ticket);
            }
            fx.push(Effect::LevelFailed {
                incline: write.value.incline(),
                outcome,
            });
        }
    }

    pub(super) fn stop_finished(&mut self, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
        if outcome == CommandOutcome::Timeout && self.stop == StopPhase::None {
            // The machine reported the stop instead of answering, and whatever the belt did
            // since then is not this Stop's.
            return;
        }
        // Not answered, but the belt is slower than any target can make it: that is the answer.
        // A Stop that was repeated may also be refused because the belt stands already.
        let measured = self.follower.measured_speed();
        let lowest = match self.speed_axis {
            Axis::Available(bounds) => bounds.lowest().speed(),
            Axis::Unavailable(_) => Speed::from_centi_kmh(1),
        };
        let stands = (outcome == CommandOutcome::Timeout || self.stop_repeats > 0)
            && outcome != CommandOutcome::LinkLost
            && measured.is_some_and(|speed| speed < lowest);
        if outcome.is_success() || stands {
            self.follower.stop_confirmed();
            self.end_stop();
            self.pause = PauseState::None;
            self.speed_plan.cancel();
            fx.push(Effect::Stopped);
            return;
        }
        if outcome == CommandOutcome::ControlNotPermitted
            && self.stop == StopPhase::Commanded
            && !self.stop_retried
        {
            self.stop_retried = true;
            // The session asks by itself if it held control until now. The user wants the belt
            // stopped, so control is asked for also if it was taken away at the machine.
            if self.session.regaining_control()
                || self.submit_safe(SafeCommand::RequestControl).is_ok()
            {
                self.stop = StopPhase::AwaitingControl {
                    remaining: STOP_CONTROL_WAIT,
                };
                fx.push(Effect::Adapted(Adaptation::AskedForControl {
                    command: BeltCommand::Stop,
                    outcome,
                }));
                fx.push(Effect::StopOnConsole);
                return;
            }
        }
        if outcome == CommandOutcome::Timeout && self.stop == StopPhase::Commanded {
            // Whether the machine took it is not known, so neither is the target it holds.
            let ticket = self.follower.speed_ticket();
            self.stop_ceiling = self.follower.speed_target().or(self.stop_ceiling);
            self.follower.speed_unanswered(ticket);
            if self.stop_repeats < STOP_REPEATS && closer(Speed::ZERO, self.stop_from, measured) {
                // The belt is slowing down. No speed target may get in its way; another Stop
                // can do no harm.
                self.stop_repeats += 1;
                fx.push(Effect::Adapted(Adaptation::Unanswered {
                    command: BeltCommand::Stop,
                    outcome,
                    measured,
                }));
                self.command_stop(fx);
                return;
            }
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Stop,
            outcome,
        });
        if outcome == CommandOutcome::LinkLost || self.stop != StopPhase::Commanded {
            // Link lost: still stopping, and `on_link_down` tells the user to stop on the
            // console. Otherwise the machine reported a stop by itself meanwhile.
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.machine_stop_usable = false;
        }
        self.fallback_stop(fx);
    }

    pub(super) fn pause_finished(&mut self, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
        if outcome.is_success() {
            self.follower.pause_confirmed();
            self.pause = PauseState::Machine;
            return;
        }
        if outcome == CommandOutcome::Overtaken {
            self.pause = PauseState::None;
            return;
        }
        // Not answered, but the machine announced a halt meanwhile or its belt stands: that is
        // the answer. A start or stop since then is the machine's word as well.
        let announced = self.pause != PauseState::Requested;
        let stands = self.belt_stands();
        if outcome == CommandOutcome::Timeout
            && let Some(ticket) = self.pause_ticket.take()
        {
            // Whether the machine took it is not known, so neither is the target it holds.
            self.follower.speed_unanswered(ticket);
        }
        if outcome == CommandOutcome::Timeout && (announced || stands) {
            fx.push(Effect::Adapted(Adaptation::Unanswered {
                command: BeltCommand::Pause,
                outcome,
                measured: self.follower.measured_speed(),
            }));
            if !announced {
                self.follower.paused_unconfirmed();
                self.pause = PauseState::Machine;
            }
            return;
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Pause,
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.machine_stop_usable = false;
        }
        if announced {
            return;
        }
        self.pause = PauseState::TimerOnly;
        if !stands {
            fx.push(Effect::PauseHoldsTimerOnly);
        }
    }

    pub(super) fn start_finished(&mut self, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
        if matches!(
            outcome,
            CommandOutcome::Overtaken | CommandOutcome::Cancelled
        ) {
            // A stop came first, at the app or at the machine.
            self.start_kick = None;
            return;
        }
        if outcome.is_success() || outcome == CommandOutcome::Timeout {
            if !outcome.is_success() {
                fx.push(Effect::Adapted(Adaptation::StartUnanswered));
                if self.start_overruled {
                    return;
                }
            }
            self.follower.start_confirmed();
            self.pause = PauseState::None;
            fx.push(Effect::PlanTimer(PlanTimer::Run));
            return;
        }
        self.start_kick = None;
        if outcome == CommandOutcome::ControlNotPermitted && self.start_retry == StartRetry::Unused
        {
            self.start_retry = StartRetry::Waiting;
            fx.push(Effect::Adapted(Adaptation::AskedForControl {
                command: BeltCommand::Start,
                outcome,
            }));
            return;
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Start,
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.machine_start_usable = false;
        }
        self.start_on_console(fx);
    }
}
