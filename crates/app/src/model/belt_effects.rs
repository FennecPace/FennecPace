//! The way to the belt controller and back: intents go in here, and what it answers, asks for and
//! reports is carried out and told here.
//!
//! [`App::feed`] is the only call into the controller's state machine, and `App::effect` the
//! only place that issues a GATT command, the controller's own passed through unchanged.

use std::time::Duration;

use fennecpace_core::control::belt::{
    BeltCommand, BeltController, Effect, Input as BeltInput, Intent, StopState, TargetView,
};
use fennecpace_core::control::follow::{MachineChange, Motion};
use fennecpace_core::safety::caps::Adjustment;
use fennecpace_core::safety::link::GateState;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::model::Step;
use fennecpace_ftms::session::{Action, CommandOutcome};

use super::check::{BeltEvent, Kind};
use super::closing::Closing;
use super::link::Link;
use super::run::{AxisChange, ConsoleNotice};
use super::text::Notice;
use super::toasts::{Axis, ToastKey};
use super::types::Command;
use super::view::ToastTone;
use super::{App, check, fields, text, view};

impl App {
    /// Passes one input to the belt controller and acts on its effects.
    pub(super) fn feed(&mut self, input: BeltInput<'_>) {
        let effects = self.belt.handle(input);
        for effect in effects {
            self.effect(effect);
        }
    }

    pub(super) fn intent_to_belt(&mut self, intent: Intent) {
        self.journal.intent(&intent);
        self.feed(BeltInput::Intent(intent));
    }

    pub(super) fn effect(&mut self, effect: Effect) {
        self.journal.effect(&effect);
        if let Effect::Gatt(Action::Write { value, .. }) = &effect {
            self.check.sent(value);
        }
        match effect {
            Effect::Gatt(action) => self.out.push(Command::Gatt(action)),
            Effect::Connected { capabilities, .. } => {
                self.capabilities = Some(capabilities);
                self.steer();
                self.backoff.reset();
                self.failed = None;
                self.remember_treadmill();
            }
            Effect::Unusable(_) if self.run.is_some() => {
                // It was usable when the run began: a reconnect that went wrong half way.
                self.out.push(Command::Disconnect);
                self.link = Link::Lost {
                    retry_in: self.retry_delay(),
                    attempt: 1,
                };
            }
            Effect::Unusable(_) => {
                self.failed = self.device.clone();
                self.block(
                    Notice {
                        title: "Not a usable treadmill".to_owned(),
                        message: "The device sends no treadmill data.".to_owned(),
                    },
                    &[ToastKey::ConnectFailed],
                );
                self.link = Link::Idle;
                self.out.push(Command::Disconnect);
            }
            Effect::LinkLost { .. } => {
                // The reconnect confirmation proposes the current step's speed, never a led one.
                if let Some(w) = self.workout_mut() {
                    w.engine.cancel_lead();
                }
                // Only a dropout hides the belt, it does not stop it.
                if let Some(run) = &mut self.run {
                    run.riding |= run.timers_running;
                } else {
                    // There is no run to carry on.
                    self.belt.ask_before_resuming();
                }
            }
            Effect::ConfirmReconnect(offer) => self.offer = Some(offer),
            Effect::CarriedOn { measured, request } => {
                self.offer = None;
                let faster = request
                    .speed
                    .filter(|&speed| speed > measured)
                    .map(|speed| {
                        // As it will be sent: never above the caps or the machine's maximum.
                        let sent = self
                            .belt
                            .speed_bounds()
                            .map_or(speed, |bounds| bounds.resolve(speed).target.speed());
                        fields::speed_label(sent, self.settings.units)
                    });
                self.toast(
                    ToastKey::CarriedOn,
                    &text::carried_on(faster.as_deref()),
                    ToastTone::Warning,
                );
            }
            // What the controller worked around is for the session log (above) and the report of
            // a control test, not the screen.
            Effect::Adapted(adaptation) => self
                .check
                .belt_event(&BeltEvent::Adapted(text::adapted(&adaptation))),
            Effect::Data(data) => {
                self.take_data(data);
                self.since_data = Some(Duration::ZERO);
            }
            Effect::MachineChanged(change) => self.machine_changed(change),
            Effect::ControlChanged(_) | Effect::Mode(_) | Effect::WaitingForBelt => {}
            Effect::Target(view) => self.targets = view,
            Effect::SpeedResolved(resolved) => {
                self.check.belt_event(&BeltEvent::Resolved {
                    kind: Kind::Speed,
                    sent: i32::from(resolved.target.centi_kmh()),
                });
                let units = self.settings.units;
                self.target_resolved(
                    Axis::Speed,
                    &fields::speed_label(resolved.requested, units),
                    &fields::speed_label(resolved.target.speed(), units),
                    resolved.adjustment,
                );
            }
            Effect::InclineResolved(resolved) => {
                self.check.belt_event(&BeltEvent::Resolved {
                    kind: Kind::Incline,
                    sent: i32::from(resolved.target.deci_percent()),
                });
                self.target_resolved(
                    Axis::Incline,
                    &fields::incline_label(resolved.requested),
                    &fields::incline_label(resolved.target.incline()),
                    resolved.adjustment,
                );
            }
            Effect::NotWritten { intent, reason } => {
                let axis = if matches!(intent, Intent::SetIncline(_)) {
                    Axis::Incline
                } else {
                    Axis::Speed
                };
                let notice = text::refused(axis, reason);
                let kind = match intent {
                    Intent::SetSpeed(_) => Some(Kind::Speed),
                    Intent::SetIncline(_) => Some(Kind::Incline),
                    Intent::Start => Some(Kind::Start),
                    Intent::RequestControl => Some(Kind::Control),
                    Intent::Reset => Some(Kind::Reset),
                    _ => None,
                };
                if let Some(kind) = kind {
                    self.check.belt_event(&BeltEvent::NotSent {
                        kind,
                        why: notice.as_ref().map_or_else(
                            || "The link was not ready.".to_owned(),
                            |n| n.message.clone(),
                        ),
                    });
                }
                if let Some(notice) = notice {
                    self.toast(ToastKey::Refused(axis), &notice, ToastTone::Warning);
                }
            }
            Effect::CommandFailed { command, outcome } => self.command_failed(command, outcome),
            Effect::Stopped => {
                self.check.belt_event(&BeltEvent::Stopped);
                self.start_stop = view::Support::Yes;
                if let Some(run) = &mut self.run
                    && run.stopping
                {
                    run.stop_confirmed = true;
                }
            }
            Effect::StopOnConsole => {
                self.check.belt_event(&BeltEvent::StopOnConsole);
                self.block(text::stop_on_console(), &[]);
            }
            Effect::StartOnConsole => {
                self.check.belt_event(&BeltEvent::StartOnConsole);
                self.start_over();
                self.block(text::start_on_console(), &[]);
            }
            Effect::PauseHoldsTimerOnly => {
                let notice = text::pause_timer_only();
                self.check.belt_event(&BeltEvent::NotSent {
                    kind: Kind::Pause,
                    why: "The treadmill takes no Pause from the app.".to_owned(),
                });
                self.toast(ToastKey::PauseTimerOnly, &notice, ToastTone::Warning);
            }
            Effect::PlanTimer(timer) => {
                if let Some(run) = &mut self.run {
                    run.held_by_user = timer == fennecpace_core::control::belt::PlanTimer::Hold;
                }
            }
            // The deck was not set level after a stop. The belt is stopped all the same, so
            // this is no failed command to put on screen: no notice, no toast, nothing that
            // would cover the stopped state or the summary. The session log has it (above),
            // and the incline on screen is the one the machine reports.
            Effect::LevelFailed { .. } => {}
        }
    }

    /// A request on `axis` will be sent as a different value: a toast says so, unless it was only
    /// snapped to the machine's increment. For the hills of a route each limit is said once a run.
    fn target_resolved(
        &mut self,
        axis: Axis,
        asked: &str,
        sent: &str,
        adjustment: Option<Adjustment>,
    ) {
        if axis == Axis::Incline
            && let Some(adjustment) = adjustment
            && let Some(w) = self.workout_mut()
            && !w.engine.snapshot().incline_overridden
            && w.engine.current_step().is_some_and(Step::follows_hills)
        {
            if w.hill_limits.contains(&adjustment) {
                return;
            }
            w.hill_limits.push(adjustment);
        }
        if let Some(notice) = text::adjusted(asked, sent, adjustment) {
            self.toast(ToastKey::TargetLimited(axis), &notice, ToastTone::Warning);
        }
    }

    /// The machine did not confirm a command: the blocking notice, and what it teaches about
    /// the machine.
    pub(super) fn command_failed(&mut self, command: BeltCommand, outcome: CommandOutcome) {
        let kind = match command {
            BeltCommand::Speed(_) => Some(Kind::Speed),
            BeltCommand::Incline(_) => Some(Kind::Incline),
            BeltCommand::Start => Some(Kind::Start),
            BeltCommand::Stop => Some(Kind::Stop),
            BeltCommand::Pause => Some(Kind::Pause),
            BeltCommand::RequestControl => Some(Kind::Control),
            BeltCommand::Reset => Some(Kind::Reset),
        };
        // A command replaced or dropped by the app itself is not an answer of the machine.
        if let Some(kind) = kind
            && !matches!(
                outcome,
                CommandOutcome::Superseded | CommandOutcome::Cancelled | CommandOutcome::Overtaken
            )
        {
            self.check.belt_event(&BeltEvent::Failed {
                kind,
                response: check::response_name(outcome),
            });
        }
        if command == BeltCommand::Start {
            self.start_over();
        }
        if outcome == CommandOutcome::OpCodeNotSupported
            && matches!(
                command,
                BeltCommand::Start | BeltCommand::Stop | BeltCommand::Pause
            )
        {
            self.start_stop = view::Support::No;
        }
        let axis = match command {
            BeltCommand::Speed(_) => Some(Axis::Speed),
            BeltCommand::Incline(_) => Some(Axis::Incline),
            BeltCommand::Start
            | BeltCommand::Stop
            | BeltCommand::Pause
            | BeltCommand::RequestControl
            | BeltCommand::Reset => None,
        };
        if axis == Some(Axis::Speed)
            && let Some(w) = self.workout_mut()
        {
            // The belt did not take the led speed: the next step ramps from its start.
            w.engine.cancel_lead();
        }
        if let Some(notice) = text::command_failed(command, outcome, self.settings.units) {
            let clears: Vec<ToastKey> = axis
                .map(|a| vec![ToastKey::TargetLimited(a), ToastKey::Refused(a)])
                .unwrap_or_default();
            self.block(notice, &clears);
        }
    }

    /// Shows an informational notice as a toast.
    pub(super) fn toast(&mut self, key: ToastKey, notice: &Notice, tone: ToastTone) {
        self.toasts.push(key, &notice.title, &notice.message, tone);
    }

    /// Shows a blocking notice in the command banner; toasts about the same thing go.
    pub(super) fn block(&mut self, notice: Notice, clears: &[ToastKey]) {
        for &key in clears {
            self.toasts.remove(key);
        }
        self.notice = Some(notice);
    }

    /// The machine wins: it changed something; the app follows and says so. In a workout the
    /// console sheet asks whether to keep the value; in a free run a toast says it.
    fn machine_changed(&mut self, change: MachineChange) {
        let units = self.settings.units;
        let (axis, label, console_value) = match change {
            MachineChange::Speed(speed) => (
                Axis::Speed,
                fields::speed_label(speed, units),
                view::int(speed.centi_kmh()),
            ),
            MachineChange::Incline(incline) => (
                Axis::Incline,
                fields::incline_label(incline),
                view::int(incline.deci_percent()),
            ),
            MachineChange::Stopped(_) => {
                if let Some(run) = &mut self.run
                    && run.stopping
                {
                    run.stop_confirmed = true;
                }
                return;
            }
            MachineChange::Paused | MachineChange::Started => return,
        };
        let planned_incline = self
            .run
            .as_ref()
            .and_then(|run| run.workout.as_ref())
            .and_then(|w| w.engine.planned().incline)
            .map(|incline| self.console_incline(incline));
        let Some(run) = &mut self.run else {
            return;
        };
        if run.stopping {
            // The belt is being stopped; the controller finishes the stop on its own.
            return;
        }
        let Some(w) = run.workout.as_mut() else {
            // One toast for both axes, as the message in a workout.
            if !self.toasts.shows(ToastKey::ConsoleChange) {
                run.console_labels = (None, None);
            }
            match axis {
                Axis::Speed => run.console_labels.0 = Some(label),
                Axis::Incline => run.console_labels.1 = Some(label),
            }
            let title = match &run.console_labels {
                (Some(speed), Some(incline)) => {
                    format!("Changed on the treadmill → {speed} · {incline}")
                }
                (Some(label), None) | (None, Some(label)) => {
                    format!("{} changed on the treadmill → {label}", axis.label())
                }
                (None, None) => return,
            };
            self.toasts.push(
                ToastKey::ConsoleChange,
                &title,
                "FennecPace follows the treadmill.",
                ToastTone::Warning,
            );
            return;
        };
        // The step's plan, not what is desired now: after an earlier console change in this
        // step nothing is desired for the axis, but the plan to go back to is still there.
        let planned = w.engine.planned();
        let plan = match axis {
            Axis::Speed => {
                w.sent_speed = None;
                planned.speed.map(|speed| view::int(speed.centi_kmh()))
            }
            Axis::Incline => {
                w.sent_incline = None;
                planned_incline.map(|incline| view::int(incline.deci_percent()))
            }
        };
        w.console_override(axis);
        run.console = Some(ConsoleNotice::after(
            run.console,
            axis,
            AxisChange {
                console_value,
                plan_value: plan,
            },
        ));
        self.toasts.remove(ToastKey::ConsoleChange);
    }

    /// The incline of a level deck, if the sheet that offers it outside a run is due: a Stop
    /// held during a link loss was carried out, and the belt controller offers to set the
    /// deck level once the reconnect is confirmed
    /// ([`fennecpace_core::control::belt::ReconnectOffer::level`]).
    ///
    /// Only with no run open (the run was ended and saved by then, and a run that is being
    /// stopped keeps its screen with Stop on it), the link up, that Stop over, and the belt
    /// stopped by the machine's word: it confirmed or reported the stop, or reports the belt
    /// standing. That is when the belt controller would write the incline at once. Not while
    /// the window is closing.
    pub(super) fn level_due(&self) -> Option<Incline> {
        let machine = self.belt.machine();
        let stopped =
            machine.motion() == Motion::Stopped || machine.measured_speed() == Some(Speed::ZERO);
        let due = self.run.is_none()
            && self.closing == Closing::No
            && self.linked()
            && self.belt.gate() == GateState::AwaitingConfirmation
            && self.belt.stop_state() == StopState::Idle
            && stopped;
        self.offer.filter(|_| due).and_then(|offer| offer.level)
    }

    pub(super) fn answer_reconnect(&mut self, resume: bool) {
        if self.run.is_none() {
            // Outside a run there is one sheet to answer: the offer to set the deck level.
            // Either answer is the reconnect confirmation; only "Level the deck" sends
            // anything, and what it sends is the one line the sheet shows.
            if self.level_due().is_some() {
                let answer = Intent::ConfirmReconnect { resume };
                if let Some(offer) = self.offer.take() {
                    self.journal.level_answered(&offer, &answer);
                }
                self.intent_to_belt(answer);
            }
            return;
        }
        // Not while the belt is being stopped: the reconnect sheet is not shown then, and
        // there is nothing to resume.
        if self.run.as_ref().is_none_or(|run| run.stopping)
            || self.belt.gate() != GateState::AwaitingConfirmation
        {
            return;
        }
        if let Some(offer) = self.offer {
            self.journal
                .level_answered(&offer, &Intent::ConfirmReconnect { resume });
        }
        if !resume && let Some(w) = self.workout_mut() {
            // The belt stays as it is for the rest of this step; the next step sends its own
            // targets.
            w.console_override(Axis::Speed);
            w.console_override(Axis::Incline);
        }
        self.offer = None;
        self.intent_to_belt(Intent::ConfirmReconnect { resume });
        // What the controller now pursues is what was confirmed; do not send it twice.
        if let Some(w) = self.workout_mut() {
            let desired = w.engine.desired();
            w.sent_speed = desired.speed;
            w.sent_incline = desired.incline;
        }
    }

    /// A new belt controller for a new device: nothing of an earlier link carries over.
    pub(super) fn fresh_belt(&mut self) {
        self.belt = BeltController::new(self.settings.control_config(), self.settings.caps());
        self.capabilities = None;
        self.start_stop = view::Support::Unknown;
        self.offer = None;
        self.targets = TargetView::default();
        self.last_data = None;
        self.data_parts = None;
        self.since_data = None;
    }

    pub(super) fn rebuild_belt_if_idle(&mut self) {
        if self.link == Link::Idle && self.run.is_none() {
            self.fresh_belt();
        }
    }
}

/// An intent in the session log's words: its name and its value in raw units, if it has one.
/// Names only; nothing is built here.
pub(super) fn intent_note(intent: &Intent) -> (&'static str, Option<i32>) {
    match *intent {
        Intent::SetSpeed(speed) => ("set_speed", Some(i32::from(speed.centi_kmh()))),
        Intent::SetIncline(incline) => ("set_incline", Some(i32::from(incline.deci_percent()))),
        Intent::Start => ("start", None),
        Intent::Pause => ("pause", None),
        Intent::Stop => ("stop", None),
        Intent::StopNow => ("stop_now", None),
        Intent::ConfirmReconnect { resume } => ("confirm_reconnect", Some(i32::from(resume))),
        Intent::RequestControl => ("request_control", None),
        Intent::Reset => ("reset", None),
        Intent::SetCaps(_) => ("set_caps", None),
        Intent::SetRampRate(rate) => ("set_ramp_rate", Some(i32::from(rate.centi_kmh_per_s()))),
    }
}

/// A command in the session log's words, as [`intent_note`].
pub(super) fn command_note(command: &BeltCommand) -> (&'static str, Option<i32>) {
    match *command {
        BeltCommand::Speed(speed) => ("set_target_speed", Some(i32::from(speed.centi_kmh()))),
        BeltCommand::Incline(incline) => (
            "set_target_inclination",
            Some(i32::from(incline.deci_percent())),
        ),
        BeltCommand::Start => ("start_or_resume", None),
        BeltCommand::Stop => ("stop", None),
        BeltCommand::Pause => ("pause", None),
        BeltCommand::RequestControl => ("request_control", None),
        BeltCommand::Reset => ("reset", None),
    }
}
