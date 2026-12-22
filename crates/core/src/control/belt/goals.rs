//! Speed and incline goals: taking them in, what waits for control, and what may be written
//! on each axis.

use super::*;

impl BeltController {
    pub(super) fn set_speed(&mut self, speed: Speed, fx: &mut Vec<Effect>) {
        let intent = Intent::SetSpeed(speed);
        // A latched Stop counts as stopping: no speed is pursued or proposed until it is done.
        if self.stop_state() != StopState::Idle {
            fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Stopping,
            });
            return;
        }
        if let Some(closed) = self.gate.closed() {
            self.gate.propose_speed(speed);
            fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Gate(closed),
            });
            if closed == GateClosed::AwaitingConfirmation {
                self.push_offer(fx);
            }
            return;
        }
        if matches!(
            self.speed_axis,
            Axis::Unavailable(Unavailable::NoControl(_))
        ) && self.ask_for_control(fx)
        {
            self.held.speed = Some(speed);
            return;
        }
        match self.speed_axis {
            Axis::Available(bounds) => {
                fx.push(Effect::SpeedResolved(bounds.resolve(speed)));
                if self.speed_plan.goal().is_none() {
                    self.forget_speed_trouble();
                }
                self.stop_wanted = false;
                self.speed_plan.request(speed);
            }
            Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Axis(reason),
            }),
        }
    }

    /// A target is wanted and control is away: asks for it, unless that is under way already.
    /// Returns whether control may come.
    pub(super) fn ask_for_control(&mut self, fx: &mut Vec<Effect>) -> bool {
        if self.session.regaining_control() {
            return true;
        }
        let asked = self.submit_safe(SafeCommand::RequestControl).is_ok();
        if asked {
            fx.push(Effect::Adapted(Adaptation::ControlForTarget));
        }
        asked
    }

    /// A new speed goal starts with a clean sheet.
    pub(super) const fn forget_speed_trouble(&mut self) {
        self.refusals = Refusals::None;
        self.unanswered = 0;
        self.unanswered_from = None;
    }

    /// Drops everything the controller would still do by itself to move or speed up the belt,
    /// the plans aside: the user stops or pauses, or somebody is at the console.
    pub(super) const fn drop_speed_attempts(&mut self) {
        self.held.speed = None;
        self.start_for_targets_due = false;
        self.start_kick = None;
        self.start_retry = StartRetry::Used;
    }

    pub(super) fn set_incline(&mut self, incline: Incline, fx: &mut Vec<Effect>) {
        let intent = Intent::SetIncline(incline);
        if let Some(closed) = self.gate.closed() {
            self.gate.propose_incline(incline);
            fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Gate(closed),
            });
            if closed == GateClosed::AwaitingConfirmation {
                self.push_offer(fx);
            }
            return;
        }
        // Asked for after the Stop: this incline, not a level deck.
        self.level_armed = false;
        if matches!(
            self.incline_axis,
            Axis::Unavailable(Unavailable::NoControl(_))
        ) && self.ask_for_control(fx)
        {
            self.held.incline = Some(incline);
            return;
        }
        match self.incline_axis {
            Axis::Available(bounds) => {
                fx.push(Effect::InclineResolved(bounds.resolve(incline)));
                if self.incline_plan.goal() != Some(incline) {
                    self.unanswered_incline = 0;
                    self.incline_refused_once = false;
                }
                self.incline_plan.request(incline);
            }
            Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Axis(reason),
            }),
        }
    }

    pub(super) fn set_caps(&mut self, caps: UserCaps, fx: &mut Vec<Effect>) {
        self.caps = caps;
        let speed_goal = self.speed_plan.goal();
        let incline_goal = self.incline_plan.goal();
        self.refresh_axes();
        // Show again what the goals in progress turn into under the new caps.
        if let Some(goal) = speed_goal {
            match self.speed_axis {
                Axis::Available(bounds) => fx.push(Effect::SpeedResolved(bounds.resolve(goal))),
                Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                    intent: Intent::SetSpeed(goal),
                    reason: Refusal::Axis(reason),
                }),
            }
        }
        if let Some(goal) = incline_goal {
            match self.incline_axis {
                Axis::Available(bounds) => fx.push(Effect::InclineResolved(bounds.resolve(goal))),
                Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                    intent: Intent::SetIncline(goal),
                    reason: Refusal::Axis(reason),
                }),
            }
        }
    }

    /// Whether the next target may be written as far as [`Habits::spacing`] goes. The ramp of a
    /// Stop does not wait for it.
    pub(super) fn target_due(&self) -> bool {
        self.target_wait.is_zero() || self.stop != StopPhase::None
    }

    /// Control was refused and the belt has started since: asks once more. Not if control was
    /// taken away at the machine or lost. Returns whether it was asked for.
    pub(super) fn ask_for_running_belt(&mut self, fx: &mut Vec<Effect>) -> bool {
        if !self.ask_when_running
            || self.control_seen
            || !self.follower.belt_running()
            || self.session.regaining_control()
            || self.stop_state() != StopState::Idle
            || !self.session_idle()
            || !matches!(
                self.session.control(),
                ControlState::Denied(NoControl::Refused(_))
            )
        {
            return false;
        }
        self.ask_when_running = false;
        let asked = self.submit_safe(SafeCommand::RequestControl).is_ok();
        if asked {
            fx.push(Effect::Adapted(Adaptation::ControlForRunningBelt));
        }
        asked
    }

    /// Control was asked for and will not come: what waited for it is dropped and surfaced.
    pub(super) fn give_up_on_control(&mut self, fx: &mut Vec<Effect>) -> bool {
        let reason = match self.session.control() {
            _ if self.session.regaining_control() => return false,
            ControlState::Denied(reason) => reason,
            ControlState::Granted | ControlState::Assumed => {
                self.control_asked = false;
                return false;
            }
        };
        if std::mem::take(&mut self.control_asked) {
            fx.push(Effect::CommandFailed {
                command: BeltCommand::RequestControl,
                outcome: match reason {
                    NoControl::Refused(outcome) => outcome,
                    _ => CommandOutcome::ControlNotPermitted,
                },
            });
        }
        let held = std::mem::take(&mut self.held);
        let refused = Refusal::Axis(Unavailable::NoControl(reason));
        let mut given_up = false;
        for intent in [
            held.speed.map(Intent::SetSpeed),
            held.incline.map(Intent::SetIncline),
        ]
        .into_iter()
        .flatten()
        {
            fx.push(Effect::NotWritten {
                intent,
                reason: refused,
            });
            given_up = true;
        }
        self.start_for_targets_due = false;
        if self.start_retry == StartRetry::Waiting {
            self.start_retry = StartRetry::Used;
            fx.push(Effect::StartOnConsole);
            given_up = true;
        }
        given_up
    }

    /// The machine does not answer speed targets, but the belt has reached the goal that was
    /// written last: that is its target then, as good as accepted.
    pub(super) fn settle_unanswered(&mut self) {
        let (Axis::Available(bounds), Some(goal), Some(measured)) = (
            self.speed_axis,
            self.speed_plan.goal(),
            self.follower.measured_speed(),
        ) else {
            return;
        };
        let goal = bounds.resolve(goal).target;
        if self.unanswered > 0
            && self.speed_write.is_none()
            && self.follower.speed_target().is_none()
            && self.follower.belt_running()
            && self.speed_echo.written() == Some(i32::from(goal.centi_kmh()))
            && i32::from(measured.centi_kmh().abs_diff(goal.centi_kmh()))
                <= speed_tolerance(&bounds)
        {
            let ticket = self.follower.speed_ticket();
            self.follower.speed_accepted(ticket, goal);
            self.unanswered = 0;
        }
    }

    /// Control is back: sends what waited for it, the Stop before everything else.
    pub(super) fn take_up_held(&mut self, fx: &mut Vec<Effect>) {
        if matches!(self.stop, StopPhase::AwaitingControl { .. }) {
            self.command_stop(fx);
            return;
        }
        if self.stop_state() != StopState::Idle || self.gate.state() != GateState::Open {
            self.held = Proposal::default();
            return;
        }
        let held = std::mem::take(&mut self.held);
        if let (Some(speed), Axis::Available(_)) = (held.speed, self.speed_axis) {
            self.speed_plan.request_now(speed);
        }
        if let (Some(incline), Axis::Available(_)) = (held.incline, self.incline_axis) {
            self.incline_plan.request(incline);
        }
        if self.start_retry == StartRetry::Waiting {
            self.start_retry = StartRetry::Used;
            if self.config.habits.start.speed_first() && self.start_with_speed(fx) {
                return;
            }
            if let Ok(id) = self.authorized(BeltWrite::Start) {
                self.start_command = Some(id);
                self.start_kick = self.kick_delay();
            } else {
                // Rule 7: a Start that cannot be sent again is not dropped in silence.
                self.start_on_console(fx);
            }
        }
    }

    /// Recomputes what may be written from the session's capabilities, control permission and
    /// the caps. A plan on an axis that is no longer writable is dropped.
    pub(super) fn refresh_axes(&mut self) {
        let (speed, incline) = match (self.session.capabilities(), self.session.control()) {
            (None, _) => (
                Axis::Unavailable(Unavailable::NotConnected),
                Axis::Unavailable(Unavailable::NotConnected),
            ),
            (Some(_), ControlState::Denied(reason)) if !self.commands_despite_refusal() => (
                Axis::Unavailable(Unavailable::NoControl(reason)),
                Axis::Unavailable(Unavailable::NoControl(reason)),
            ),
            (Some(capabilities), _) => (
                self.speed_axis_of(capabilities),
                self.incline_axis_of(capabilities),
            ),
        };
        self.speed_axis = speed;
        self.incline_axis = incline;
        if matches!(self.speed_axis, Axis::Unavailable(_)) {
            self.speed_plan.cancel();
        }
        if matches!(self.incline_axis, Axis::Unavailable(_)) {
            self.incline_plan.cancel();
        }
        if self.mode.is_some() {
            self.mode = Some(self.current_mode());
        }
    }

    pub(super) fn speed_axis_of(&self, capabilities: &Capabilities) -> Axis<SpeedBounds> {
        // Unreadable feature bits count as "not offered": nothing is tried on a guess.
        let offered = capabilities.feature.is_some_and(|feature| {
            feature
                .target_setting
                .contains(TargetSettingFeatures::SPEED)
        });
        if !offered || self.speed_refused {
            return Axis::Unavailable(Unavailable::NotSupported);
        }
        match SpeedLimits::from_report(&capabilities.speed_range) {
            Err(error) => Axis::Unavailable(Unavailable::Range(error)),
            Ok(limits) => match SpeedBounds::new(limits, &self.caps, self.speed_grid) {
                Ok(bounds) => Axis::Available(bounds),
                Err(_) => Axis::Unavailable(Unavailable::CapBelowMachineMinimum),
            },
        }
    }

    pub(super) fn incline_axis_of(&self, capabilities: &Capabilities) -> Axis<InclineBounds> {
        let offered = capabilities.feature.is_some_and(|feature| {
            feature
                .target_setting
                .contains(TargetSettingFeatures::INCLINATION)
        });
        if !offered || self.incline_refused {
            return Axis::Unavailable(Unavailable::NotSupported);
        }
        match InclineLimits::from_report(&capabilities.inclination_range) {
            Err(error) => Axis::Unavailable(Unavailable::Range(error)),
            Ok(limits) => match InclineBounds::new(limits, &self.caps) {
                Ok(bounds) => Axis::Available(bounds),
                Err(_) => Axis::Unavailable(Unavailable::CapBelowMachineMinimum),
            },
        }
    }

    pub(super) fn current_mode(&self) -> ProductMode {
        match (
            self.speed_axis.machine_capable(),
            self.incline_axis.machine_capable(),
        ) {
            (true, true) => ProductMode::FullControl,
            (false, true) => ProductMode::InclineControl,
            (true, false) => ProductMode::SpeedControl,
            (false, false) => ProductMode::Coach,
        }
    }
}
