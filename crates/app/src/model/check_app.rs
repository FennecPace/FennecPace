//! The check of a treadmill in the app: its wishes granted, and what it found out used.
//!
//! The feature `machine-check` adds a read-only check of a device and, as a second step the
//! user has to ask for and confirm, a control test ([`check`]). The read-only check runs in
//! the driver on a link of its own; the app's own link to a treadmill is closed first.
//!
//! The control test is an ordinary free run that a script drives instead of the user. The
//! script lives in [`check`] and can only wish for things ([`check::Ask`]); `App::ask_belt`
//! turns each wish into the belt controller intent that the run screen's own controls send
//! (`Intent::Start`, `Intent::SetSpeed`, `Intent::SetIncline`), and its Stop is
//! `App::stop`, the Stop button's. So caps, ramp, the write gate, the reconnect rule and
//! the latched Stop apply to the test exactly as to a run, Stop works at every moment, and
//! closing the window during the test goes through the close sheet. The test's run is not
//! saved to the history.

use std::time::Duration;

use fennecpace_core::control::belt::{Habits, Intent, StopState};
use fennecpace_core::features::Feature;
use fennecpace_ftms::session::ControlState;
use fennecpace_scan::runlog::IntentSource;

use super::check::{Ask, Belt, BeltEvent, Bounds, Kind, Plan, Wish};
use super::link::Link;
use super::machine::{incline_of, speed_of};
use super::steering::ControlFacts;
use super::types::{Command, DeviceId, UiIntent};
use super::{App, steering, types};

impl App {
    /// What is known about the connected treadmill from a control test.
    pub(super) fn facts(&self) -> Option<&ControlFacts> {
        match self.device.as_ref()? {
            DeviceId::Simulator => self.sim_facts.as_ref(),
            DeviceId::Ble(id) => self.saved.get(id)?.learned.facts.as_ref(),
        }
    }

    /// Stores `facts` for the connected treadmill: with the saved device, or for the simulated
    /// one until the app closes.
    fn keep_facts(&mut self, facts: Option<ControlFacts>) {
        match &self.device {
            None => {}
            Some(DeviceId::Simulator) => self.sim_facts = facts,
            Some(DeviceId::Ble(id)) => {
                let id = id.clone();
                if self.saved.learn_facts(&id, facts) {
                    self.save_devices();
                }
            }
        }
    }

    /// The treadmill has just said what it is: hands the belt controller what
    /// a control test found out about it, or drops that if the treadmill has changed since.
    pub(super) fn steer(&mut self) {
        let mark = self.mark();
        let known = self.facts().cloned();
        let habits = match (&mark, &known) {
            (Some(mark), Some(facts)) if facts.machine == *mark => facts.habits(),
            (Some(_), Some(_)) => {
                self.journal
                    .remark(&"the treadmill reports other features: control test findings dropped");
                self.keep_facts(None);
                Habits::default()
            }
            // Not everything could be read this time: nothing is used and nothing is lost.
            _ => Habits::default(),
        };
        self.belt.set_habits(habits);
        if habits != Habits::default() {
            self.journal
                .remark(&format_args!("control test findings in use: {habits:?}"));
        }
    }

    /// Takes over what a control test that just ended found out.
    fn learn_control(&mut self) {
        let found = self.check.take_found();
        let mark = self.mark();
        if let (Some(mut found), Some(mark)) = (found, mark) {
            found.machine = mark;
            let mut facts = self.facts().cloned().unwrap_or_default();
            facts.merge(&found);
            self.journal
                .remark(&format_args!("control test found: {found:?}"));
            self.keep_facts(Some(facts));
        }
        self.use_facts();
    }

    /// What the connected treadmill says about itself, to compare.
    pub(super) fn mark(&self) -> Option<String> {
        self.capabilities.as_ref().and_then(steering::machine_mark)
    }

    /// Hands the stored findings to the belt controller again.
    fn use_facts(&mut self) {
        let mark = self.mark();
        let habits = self
            .facts()
            .filter(|facts| mark.as_ref() == Some(&facts.machine))
            .map_or_else(Habits::default, ControlFacts::habits);
        let _none = self.belt.probe_spacing(None);
        self.belt.set_habits(habits);
    }

    /// The user allows commands to a treadmill that refuses control, or takes that back. Only
    /// after a test in which it obeyed, and not from within a run; taking it back works always.
    fn allow_despite_refusal(&mut self, allowed: bool) {
        if allowed && self.run.is_some() {
            return;
        }
        let Some(mut facts) = self.facts().cloned() else {
            return;
        };
        if allowed && facts.obeys_despite_refusal != Some(true) {
            return;
        }
        if facts.despite_refusal_allowed == allowed {
            return;
        }
        facts.despite_refusal_allowed = allowed;
        let what = if allowed {
            "the user allows commands although the treadmill refuses control"
        } else {
            "the user no longer allows commands without control"
        };
        self.journal.remark(&what);
        self.keep_facts(Some(facts));
        self.use_facts();
    }

    /// The belt as the control test's script may see it.
    fn belt_snapshot(&self) -> Belt {
        let machine = self.belt.machine();
        Belt {
            link_ok: self.link_ok(),
            in_control: self.belt.may_command(),
            granted: self.belt.control().is_usable(),
            refused: matches!(
                self.belt.control(),
                ControlState::Denied(fennecpace_ftms::session::NoControl::Refused(_))
            ),
            asking_control: self.belt.regaining_control(),
            link_idle: self.link == Link::Idle,
            running: machine.belt_running(),
            standing: self.belt.belt_stands(),
            stopping: self.belt.stop_state() != StopState::Idle,
            ramp_step: i32::from(self.belt.ramp().step.get()),
            speed: machine.measured_speed().map(|s| i32::from(s.centi_kmh())),
            incline: machine
                .measured_incline()
                .map(|i| i32::from(i.deci_percent())),
            target_speed: self.targets.speed.map(|s| i32::from(s.centi_kmh())),
            speed_pending: self.targets.speed_goal.is_some(),
            target_incline: self.targets.incline.map(|i| i32::from(i.deci_percent())),
            incline_pending: self.targets.incline_goal.is_some(),
            run_open: self.run.is_some(),
        }
    }

    /// What the belt controller would write on each axis once it may command the machine: caps and
    /// machine range applied.
    pub(super) fn test_plan(&self) -> Plan {
        Plan {
            speed: self.belt.speed_bounds_with_control().map(|b| Bounds {
                low: i32::from(b.lowest().centi_kmh()),
                high: i32::from(b.highest().centi_kmh()),
                step: i32::from(b.limits().increment().get()),
            }),
            incline: self.belt.incline_bounds_with_control().map(|b| Bounds {
                low: i32::from(b.lowest().deci_percent()),
                high: i32::from(b.highest().deci_percent()),
                step: i32::from(b.limits().increment().get()),
            }),
        }
    }

    /// Moves the check on after every input.
    pub(super) fn poll_check(&mut self) {
        if !self.check.is_open() {
            return;
        }
        let testing = self.check.is_testing();
        let wishes = self.check.poll(&self.belt_snapshot(), self.test_plan());
        self.grant(wishes);
        if testing && !self.check.is_testing() {
            self.learn_control();
        }
    }

    /// Does what the check asked for.
    fn grant(&mut self, wishes: Vec<Wish>) {
        for wish in wishes {
            match wish {
                Wish::StartCheck(device) => {
                    // The check uses a link of its own: the app's is closed first.
                    if let Some(key) = self.device.as_ref().map(|d| d.key().to_owned()) {
                        self.disconnect(&key);
                    }
                    self.out.push(Command::StartCheck(device));
                }
                Wish::CancelCheck => self.out.push(Command::CancelCheck),
                Wish::Connect(device) => {
                    if self.device.as_ref() != Some(&device)
                        && let Some(key) = self.device.as_ref().map(|d| d.key().to_owned())
                    {
                        self.disconnect(&key);
                    }
                    self.connect(device);
                }
                Wish::Disconnect(device) => self.disconnect(device.key()),
                Wish::OpenRun => self.start_free_run(),
                Wish::Belt(ask) => self.ask_belt(ask),
                Wish::Export {
                    file_name,
                    contents,
                } => self.out.push(Command::ExportReport {
                    file_name,
                    contents,
                }),
                Wish::SimProfile(profile) => self.out.push(Command::SimProfile(profile)),
            }
        }
    }

    /// One step of the control test, as the intent the run screen's own control sends. Only
    /// during the test's run; the belt controller decides what is written, as for any intent.
    pub(super) fn ask_belt(&mut self, ask: Ask) {
        if self.run.is_none() || !self.check.is_testing() {
            return;
        }
        let asked = self.journal.scope(&IntentSource::Check);
        if let Some(habits) = self.check.habits() {
            self.belt.set_habits(habits);
        }
        if !matches!(ask, Ask::Pace { .. }) {
            let _none = self.belt.probe_spacing(None);
        }
        match ask {
            Ask::Start => self.intent_to_belt(Intent::Start),
            Ask::Speed(value) => self.intent_to_belt(Intent::SetSpeed(speed_of(i64::from(value)))),
            Ask::Incline(value) => {
                self.intent_to_belt(Intent::SetIncline(incline_of(i64::from(value))));
            }
            Ask::Pause => self.intent_to_belt(Intent::Pause),
            Ask::Control => self.intent_to_belt(Intent::RequestControl),
            Ask::Pace { ms, goal } => {
                let spacing = Duration::from_millis(u64::from(ms));
                if self.belt.probe_spacing(Some(spacing)).is_some() {
                    self.intent_to_belt(Intent::SetSpeed(speed_of(i64::from(goal))));
                } else {
                    self.check.belt_event(&BeltEvent::NotSent {
                        kind: Kind::Speed,
                        why: "Faster than your ramp, so the app never needs it.".to_owned(),
                    });
                }
            }
            Ask::Reset => self.intent_to_belt(Intent::Reset),
            // The test goes on, and so does its run.
            Ask::Halt => self.intent_to_belt(Intent::Stop),
            Ask::Finish => self.finish_run(false),
            Ask::Stop => self.stop(),
        }
        self.journal.scope(&asked);
    }

    pub(super) fn check_intent(&mut self, intent: UiIntent) {
        // The entry point is the feature's gate; what is open may always be left.
        let enabled = self.feature(Feature::MachineCheck);
        let wishes: Vec<Wish> = match intent {
            UiIntent::CheckDevice(key) => {
                if !enabled || self.run.is_some() {
                    return;
                }
                let Some((device, name)) = self.checkable(&key) else {
                    return;
                };
                self.check.start(device, name).into_iter().collect()
            }
            UiIntent::CancelCheck => self.check.cancel().into_iter().collect(),
            UiIntent::CloseCheck => {
                self.keep_check_report();
                self.check.close()
            }
            UiIntent::ExportCheck => {
                let stamp = fennecpace_scan::time::utc(
                    std::time::UNIX_EPOCH + Duration::from_millis(self.now.0),
                )
                .compact;
                self.check.export(&stamp).into_iter().collect()
            }
            UiIntent::StartControlTest => {
                if !enabled || self.run.is_some() {
                    return;
                }
                self.check.request_test().into_iter().collect()
            }
            UiIntent::AnswerControlTest(yes) => {
                let wish = self.check.answer_test(yes);
                if let Some(habits) = self.check.habits() {
                    self.belt.set_habits(habits);
                }
                wish.into_iter().collect()
            }
            UiIntent::AllowDespiteRefusal(allowed) => {
                self.allow_despite_refusal(allowed);
                return;
            }
            UiIntent::ConfirmControlTest => {
                if self.run.is_some() || !self.link_ok() {
                    return;
                }
                self.check.confirm_test().into_iter().collect()
            }
            UiIntent::CancelControlTest => self.check.cancel_test().into_iter().collect(),
            UiIntent::SetCheckProfile(index) => {
                if !enabled || self.run.is_some() {
                    return;
                }
                let wish = self.check.set_profile(index);
                // The simulator changes machine only while nothing is connected to it.
                if wish.is_some() && self.device == Some(DeviceId::Simulator) {
                    self.disconnect(types::SIMULATOR_KEY);
                }
                if wish.is_some() {
                    // Another simulated machine: nothing found on the last one holds.
                    self.sim_facts = None;
                }
                wish.into_iter().collect()
            }
            _ => return,
        };
        self.grant(wishes);
    }
}
