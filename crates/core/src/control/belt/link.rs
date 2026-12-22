//! What the session reports: data, status events, a new link, a lost link, a change of
//! control, and the offer of the reconnect confirmation.

use super::*;

impl BeltController {
    pub(super) fn drain(&mut self, fx: &mut Vec<Effect>) {
        while let Some(output) = self.inbox.pop_front() {
            let reported = self.follower.measured_speed().is_some();
            match output {
                Output::Do(action) => fx.push(Effect::Gatt(action)),
                Output::Ready {
                    capabilities,
                    control,
                } => self.on_ready(capabilities, control, fx),
                Output::SetupFailed(failure) => fx.push(Effect::Unusable(failure)),
                Output::LinkDown => self.on_link_down(fx),
                Output::Data(data) => {
                    self.follower.data(&data);
                    fx.push(Effect::Data(data));
                    if data.instantaneous_speed.is_some() {
                        self.since_speed = Duration::ZERO;
                        self.carry_on_if_unchanged(fx);
                    }
                }
                Output::Status(status) => {
                    if let Some(echo) = self.echo_of(&status) {
                        fx.push(Effect::Adapted(Adaptation::EchoIgnored(echo)));
                    } else if let Some(change) = self.follower.status(&status) {
                        self.on_machine_change(change, fx);
                    }
                }
                Output::Finished {
                    id,
                    request,
                    outcome,
                } => {
                    if request == SafeCommand::RequestControl.request() && !outcome.is_success() {
                        self.ask_when_running = !self.follower.belt_running();
                    }
                    self.on_finished(id, outcome, fx);
                }
                Output::ControlChanged(control) => self.on_control_changed(control, fx),
                // Diagnostics of the session; nothing to act on.
                Output::Undecodable { .. } | Output::UnexpectedResponse { .. } => {}
            }
            if reported && self.follower.measured_speed().is_none() {
                // The belt speed was forgotten because the belt starts anew. How long the
                // machine is silent about the new one counts from here: time that passed
                // before, however much in one step of the clock, says nothing about it.
                self.since_speed = Duration::ZERO;
            }
        }
    }

    /// Whether a status event only repeats a target the app wrote, and which.
    pub(super) fn echo_of(&mut self, status: &Status) -> Option<MachineChange> {
        match *status {
            Status::TargetSpeedChanged(speed) => {
                let value = i32::from(speed);
                let tolerance = match &self.speed_axis {
                    Axis::Available(bounds) => speed_tolerance(bounds),
                    Axis::Unavailable(_) => 0,
                };
                let echo = self.speed_echo.take_echo(value, tolerance);
                self.speed_echoed |= echo;
                echo.then_some(MachineChange::Speed(Speed::from_centi_kmh(speed)))
            }
            Status::TargetInclineChanged(incline) => {
                let value = i32::from(incline);
                let echo = self.incline_echo.take_echo(value, INCLINE_TOLERANCE);
                self.incline_echoed |= echo;
                echo.then_some(MachineChange::Incline(Incline::from_deci_percent(incline)))
            }
            _ => None,
        }
    }

    /// The machine reported its belt speed. After a reconnect this decides whether the run
    /// carries on without a question ([`LinkGate::carry_on`]).
    pub(super) fn carry_on_if_unchanged(&mut self, fx: &mut Vec<Effect>) {
        let Some(measured) = self.follower.measured_speed() else {
            return;
        };
        let incline = self.follower.measured_incline();
        let Some(request) = self.gate.carry_on(measured, incline) else {
            return;
        };
        self.offered = None;
        self.level_offer = false;
        fx.push(Effect::CarriedOn { measured, request });
        if let Some(speed) = request.speed {
            self.set_speed(speed, fx);
        }
        if let Some(incline) = request.incline {
            self.set_incline(incline, fx);
        }
    }

    pub(super) fn on_ready(
        &mut self,
        capabilities: Capabilities,
        control: ControlState,
        fx: &mut Vec<Effect>,
    ) {
        // What an earlier machine refused says nothing about this link.
        let usable = self.config.machine_commands == MachineCommands::Probe;
        self.machine_stop_usable = usable;
        self.machine_start_usable = usable;
        self.speed_refused = false;
        self.incline_refused = false;
        self.speed_grid = SpeedGrid::Exact;
        self.start_for_targets_used = false;
        self.carry_on_wait = CARRY_ON_WAIT;
        if control.is_usable() {
            self.control_seen = true;
        }
        self.refresh_axes();
        let mode = self.current_mode();
        self.mode = Some(mode);
        self.published_mode = Some(mode);
        let gate = self.gate.link_ready();
        fx.push(Effect::Connected {
            capabilities,
            control,
            mode,
        });
        if gate == GateState::AwaitingConfirmation {
            self.push_offer(fx);
        }
        if self.gate.stop_latched() {
            // The exception to rule 3: the latched Stop does not wait for the confirmation. It
            // acts as soon as the machine has reported what the belt is doing.
            self.stop = StopPhase::AwaitingReport {
                blind_stop_in: Some(LATCHED_STOP_REPORT_WAIT),
            };
        }
    }

    pub(super) fn on_link_down(&mut self, fx: &mut Vec<Effect>) {
        let stopping = self.stop != StopPhase::None;
        // A stop that was being written, as opposed to a latched one still waiting.
        let writing = !matches!(
            self.stop,
            StopPhase::None | StopPhase::AwaitingReport { .. }
        );
        // Levelling the deck stays on offer only with a Stop that is still to be finished on
        // the next link: one that waits latched, or one that was being written and is latched
        // below (then also if its levelling was armed, by the open gate or by the user's
        // answer). A Stop that was carried out is over: what the machine does while the link
        // is down is not known, so its offer ends here.
        let level_offer = if writing {
            self.level_offer || self.level_armed
        } else {
            self.level_offer && self.gate.stop_latched()
        };
        // What the app was pursuing: its goal if it had one, else the target the machine held.
        let pursued = Proposal {
            speed: if stopping {
                None
            } else {
                self.speed_plan
                    .goal()
                    .or(self.held.speed)
                    .or(self.follower.speed_target())
            },
            incline: self
                .incline_plan
                .goal()
                .or(self.held.incline)
                .or(self.follower.incline_target()),
        };
        // What the belt can be doing if nobody touches it until the link is back. Only a run
        // that was going on carries on: not one that was paused or is being stopped.
        let lost_write = std::mem::take(&mut self.lost_write);
        let belt = match self.follower.measured_speed() {
            Some(measured)
                if self.follower.belt_running()
                    && !stopping
                    && !self.stop_wanted
                    && self.pause == PauseState::None =>
            {
                Some(BeltBefore::new(
                    (measured, self.follower.measured_incline()),
                    &[
                        (self.follower.speed_target(), self.follower.incline_target()),
                        lost_write,
                    ],
                ))
            }
            _ => None,
        };
        self.gate.link_lost(pursued, belt);
        if stopping {
            // The stop could not be completed from here. It is latched and carried out when
            // the link is back (the exception to rule 3). A Stop that was only waiting stays
            // latched with its expiry clock as it is: a flapping link does not extend it.
            self.gate.withdraw_speed();
            if writing {
                self.gate.latch_stop();
            }
            fx.push(Effect::StopOnConsole);
        }
        // Rule 3: nothing pending survives the link. That includes the levelling of the deck
        // after a Stop: whatever armed it, it is not armed on the next link. At most it is
        // offered there, and then written only after the user confirmed that reconnect.
        self.speed_plan.cancel();
        self.incline_plan.cancel();
        self.speed_write = None;
        self.incline_write = None;
        self.level_armed = false;
        self.level_offer = level_offer;
        self.offered = None;
        self.level_write = None;
        self.stop_command = None;
        self.pause_command = None;
        self.start_command = None;
        self.control_command = None;
        self.stop = StopPhase::None;
        // What the old link refused or left unanswered says nothing about the next one: a
        // Stop latched here gets its retries again.
        self.stop_retried = false;
        self.stop_repeats = 0;
        self.stop_ceiling = None;
        self.pause = PauseState::None;
        self.waiting_for_belt = false;
        self.drop_speed_attempts();
        self.forget_speed_trouble();
        self.held = Proposal::default();
        self.speed_echo = EchoWindow::default();
        self.incline_echo = EchoWindow::default();
        self.unanswered_incline = 0;
        self.incline_refused_once = false;
        self.start_for_targets = None;
        self.start_kick_write = None;
        self.start_speed = None;
        self.reset_command = None;
        self.target_wait = Duration::ZERO;
        self.ask_when_running = false;
        self.probe_spacing(None);
        self.control_asked = false;
        self.follower.link_lost();
        self.refresh_axes();
        self.mode = None;
        self.published_mode = None;
        fx.push(Effect::LinkLost {
            would_resume: self.gate.proposal(),
        });
    }

    /// Rule 4: the machine wins. The app drops its own plan and does not send it again.
    pub(super) fn on_machine_change(&mut self, change: MachineChange, fx: &mut Vec<Effect>) {
        // Somebody was at the machine since the link came back: the user is asked.
        self.gate.ask_first();
        if change.overrides_speed() {
            self.speed_plan.cancel();
            self.drop_speed_attempts();
            self.waiting_for_belt = false;
            // What the machine announces from here on is not the echo of an earlier write.
            self.speed_echo.close();
            match (self.stop, change) {
                // The machine stopped: whatever the app was doing to stop is done. A Stop
                // command still in flight is answered later and needs no fallback then.
                (_, MachineChange::Stopped(_)) => self.end_stop(),
                // Someone is at the console during a gentle stop: finish the stop with the
                // machine's own Stop, not with more target writes.
                (StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. }, _) => {
                    self.command_stop(fx);
                }
                // Without a machine Stop there is nothing left but the console, which the user
                // is already at.
                (StopPhase::FallbackRamp, _) => self.end_stop(),
                // A latched Stop that still waits for the belt speed keeps waiting.
                (
                    StopPhase::None
                    | StopPhase::Commanded
                    | StopPhase::AwaitingControl { .. }
                    | StopPhase::AwaitingReport { .. },
                    _,
                ) => {}
            }
        }
        if change.overrides_incline() {
            self.incline_plan.cancel();
            self.held.incline = None;
            self.incline_echo.close();
            // The console set the incline, or the machine was reset: the deck is the machine's.
            self.level_armed = false;
            self.level_offer = false;
        }
        if change == MachineChange::Started {
            self.stop_wanted = false;
            // The belt runs again: the stop the deck was to be levelled for is over.
            self.level_armed = false;
            self.level_offer = false;
        }
        match change {
            MachineChange::Started if self.pause == PauseState::Machine => {
                self.pause = PauseState::None;
                fx.push(Effect::PlanTimer(PlanTimer::Run));
            }
            // Said instead of an answer, or after the app gave up waiting for one.
            MachineChange::Paused
                if matches!(self.pause, PauseState::Requested | PauseState::TimerOnly) =>
            {
                self.pause = PauseState::Machine;
            }
            MachineChange::Stopped(_) => self.pause = PauseState::None,
            _ => {}
        }
        if matches!(change, MachineChange::Stopped(_) | MachineChange::Paused) {
            self.start_overruled = true;
        }
        // Nor does a Start that still waits its turn go out after that. Only the announcement
        // of the app's own Pause says nothing about a Start asked for since.
        if matches!(change, MachineChange::Stopped(_))
            || (change == MachineChange::Paused && self.pause_command.is_none())
        {
            let mut out = Vec::new();
            self.session.cancel_queued_start(&mut out);
            self.inbox.extend(out);
        }
        fx.push(Effect::MachineChanged(change));
    }

    pub(super) fn on_control_changed(&mut self, control: ControlState, fx: &mut Vec<Effect>) {
        // Granted, or taken away: from here on a refusal is not the one the user was asked
        // about. A refusal leaves it as it is, and so does the app's own Reset.
        if !matches!(
            control,
            ControlState::Denied(NoControl::Refused(_) | NoControl::ClientReset)
        ) {
            self.control_seen = true;
        }
        match control {
            // Being asked for again: what the app is after waits for it.
            ControlState::Denied(NoControl::NotPermitted | NoControl::Refused(_)) => {
                if self.stop == StopPhase::None {
                    self.held.speed = self.speed_plan.goal().or(self.held.speed);
                }
                self.held.incline = self.incline_plan.goal().or(self.held.incline);
            }
            // Taken away at the machine: the old goals are over (rule 4).
            ControlState::Denied(_) => {
                self.drop_speed_attempts();
                self.held = Proposal::default();
            }
            ControlState::Granted | ControlState::Assumed => {}
        }
        self.refresh_axes();
        if matches!(control, ControlState::Denied(_)) {
            // Nothing can be written now, and the deck is not moved whenever control returns.
            self.level_armed = false;
            self.level_offer = false;
            match self.stop {
                // The ramp cannot continue without control. The machine's Stop needs none.
                StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. } => {
                    self.command_stop(fx);
                }
                StopPhase::FallbackRamp => {
                    self.end_stop();
                    fx.push(Effect::StopOnConsole);
                }
                StopPhase::None
                | StopPhase::Commanded
                | StopPhase::AwaitingControl { .. }
                | StopPhase::AwaitingReport { .. } => {}
            }
        }
        fx.push(Effect::ControlChanged(control));
        if control.is_usable() {
            self.take_up_held(fx);
        }
    }

    /// What confirming the reconnect would request, under the bounds in force now.
    ///
    /// Levelling the deck is part of it only after a latched Stop (`level_offer`), only if no
    /// target is proposed, the incline can be written, and the deck is not level already as
    /// far as the machine has said. See [`ControlConfig::level_after_stop`].
    pub(super) fn offer(&self) -> ReconnectOffer {
        let proposal = self.gate.proposal();
        ReconnectOffer {
            level: match self.incline_axis {
                Axis::Available(bounds) if self.level_offer && proposal.is_empty() => {
                    let level = bounds.level();
                    (!self.deck_is_level(level)).then_some(level.incline())
                }
                _ => None,
            },
            speed: match (self.speed_axis, proposal.speed) {
                (Axis::Available(bounds), Some(speed)) => Some(bounds.resolve(speed)),
                _ => None,
            },
            incline: match (self.incline_axis, proposal.incline) {
                (Axis::Available(bounds), Some(incline)) => Some(bounds.resolve(incline)),
                _ => None,
            },
        }
    }

    /// Tells the app what confirming the reconnect would request.
    pub(super) fn push_offer(&mut self, fx: &mut Vec<Effect>) {
        let offer = self.offer();
        self.offered = Some(offer);
        fx.push(Effect::ConfirmReconnect(offer));
    }

    /// Reports the view and the mode if they changed since the last input, and the reconnect
    /// offer if it is not what the app was told last (rule 3: the confirmation shows what
    /// will be sent).
    pub(super) fn publish(&mut self, fx: &mut Vec<Effect>) {
        if self.gate.state() == GateState::AwaitingConfirmation
            && self.offered.is_some_and(|told| told != self.offer())
        {
            self.push_offer(fx);
        }
        let view = self.view();
        if view != self.shown {
            self.shown = view;
            fx.push(Effect::Target(view));
        }
        // Control that is being asked for again is expected back in a moment: the app keeps the
        // mode it shows until that is decided.
        if let Some(mode) = self.mode
            && !self.session.regaining_control()
            && self.published_mode != Some(mode)
        {
            self.published_mode = Some(mode);
            fx.push(Effect::Mode(mode));
        }
    }
}
