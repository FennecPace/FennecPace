//! Following the machine: what it reports is the truth (safety rule 4, "the machine wins").
//!
//! [`Follower`] keeps the app's picture of the machine: the targets the machine has accepted or
//! announced, the measured speed and incline, and whether the belt is running. It is fed only
//! with things the machine said: Fitness Machine Status events (`0x2ADA`), Treadmill Data
//! (`0x2ACD`), and confirmed command results.
//!
//! Two rules are decided here:
//!
//! - **Rule 4.** A change made on the console arrives as a status event and replaces the known
//!   target. FTMS §4.17.1 says the machine does not echo the app's own writes; for machines
//!   that do, the controller recognises the echo and does not pass it on here.
//!   [`Follower::status`] returns a [`MachineChange`] that tells the controller which of the
//!   app's own plans to drop; it drops them and never re-sends an older target.
//! - **Rule 7.** The target the UI shows is [`Follower::speed_target`] /
//!   [`Follower::incline_target`]: only values the machine accepted or announced. A write that
//!   fails or times out never gets here.
//!
//! A write that is in flight while the console changes the same value is settled by a
//! [`WriteTicket`]: the ticket taken before the write is stale after the status event, so the
//! late "success" of the app's write does not overwrite what the console set.

use fennecpace_ftms::codec::control_point::StopKind;
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::codec::treadmill_data::{SINT16_NOT_AVAILABLE, TreadmillData};

use crate::safety::caps::{BoundedIncline, BoundedSpeed};
use crate::units::{Incline, Speed};

/// What the belt is doing, as far as the machine has said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Motion {
    /// Nothing was reported yet on this link.
    Unknown,
    /// Started or resumed.
    Running,
    /// Paused.
    Paused,
    /// Stopped.
    Stopped,
}

/// Why the machine stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopCause {
    /// Stop pressed on the console (or sent by another client).
    Console,
    /// The safety key was pulled.
    SafetyKey,
    /// The machine was reset.
    Reset,
}

/// A change the machine made by itself. The app follows it (rule 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MachineChange {
    /// The target speed was changed on the console.
    Speed(Speed),
    /// The target incline was changed on the console.
    Incline(Incline),
    /// The belt was stopped.
    Stopped(StopCause),
    /// The belt was paused on the console.
    Paused,
    /// The belt was started or resumed on the console.
    Started,
}

impl MachineChange {
    /// Whether the app must drop its own speed plan: the machine set another speed or stopped.
    #[must_use]
    pub const fn overrides_speed(&self) -> bool {
        matches!(self, Self::Speed(_) | Self::Stopped(_) | Self::Paused)
    }

    /// Whether the app must drop its own incline plan.
    #[must_use]
    pub const fn overrides_incline(&self) -> bool {
        matches!(self, Self::Incline(_) | Self::Stopped(StopCause::Reset))
    }
}

/// Taken before a target write; says whether the machine changed that target meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WriteTicket {
    epoch: u64,
}

/// The app's picture of the machine. See the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Follower {
    speed_target: Option<u16>,
    incline_target: Option<i16>,
    measured_speed: Option<u16>,
    measured_incline: Option<i16>,
    motion: Motion,
    /// Count of machine-side changes to the speed target. Wrapping: only equality matters.
    speed_epoch: u64,
    incline_epoch: u64,
    /// An incline write of the app was left without an answer, and the machine has neither
    /// accepted nor announced an incline target since: it may hold the old target or the new
    /// one, so the incline it reports does not say where the deck is heading.
    incline_uncertain: bool,
}

impl Follower {
    /// Nothing known.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            speed_target: None,
            incline_target: None,
            measured_speed: None,
            measured_incline: None,
            motion: Motion::Unknown,
            speed_epoch: 0,
            incline_epoch: 0,
            incline_uncertain: false,
        }
    }

    /// The speed target the machine accepted or announced last, if known. This, and nothing
    /// else, is the speed target the UI may show (rule 7).
    #[must_use]
    pub const fn speed_target(&self) -> Option<Speed> {
        match self.speed_target {
            Some(speed) => Some(Speed::from_centi_kmh(speed)),
            None => None,
        }
    }

    /// The incline target the machine accepted or announced last, if known.
    #[must_use]
    pub const fn incline_target(&self) -> Option<Incline> {
        match self.incline_target {
            Some(incline) => Some(Incline::from_deci_percent(incline)),
            None => None,
        }
    }

    /// The belt speed from the latest Treadmill Data that carried one.
    #[must_use]
    pub const fn measured_speed(&self) -> Option<Speed> {
        match self.measured_speed {
            Some(speed) => Some(Speed::from_centi_kmh(speed)),
            None => None,
        }
    }

    /// The incline from the latest Treadmill Data that carried one.
    #[must_use]
    pub const fn measured_incline(&self) -> Option<Incline> {
        match self.measured_incline {
            Some(incline) => Some(Incline::from_deci_percent(incline)),
            None => None,
        }
    }

    /// Whether an incline write was left unanswered and the machine has not said since which
    /// incline target it holds. While that is so, neither [`Self::incline_target`] nor
    /// [`Self::measured_incline`] says where the deck is heading.
    #[must_use]
    pub const fn incline_uncertain(&self) -> bool {
        self.incline_uncertain
    }

    /// What the belt is doing, from status events and confirmed commands.
    #[must_use]
    pub const fn motion(&self) -> Motion {
        self.motion
    }

    /// Whether the machine reports a belt speed above zero. `false` while no speed was reported.
    #[must_use]
    pub const fn belt_moving(&self) -> bool {
        matches!(self.measured_speed, Some(speed) if speed > 0)
    }

    /// Whether the belt is running: it moves, and the machine has not reported a stop or
    /// pause since. While a stopped belt is still slowing down this is already `false`.
    #[must_use]
    pub const fn belt_running(&self) -> bool {
        self.belt_moving() && !matches!(self.motion, Motion::Stopped | Motion::Paused)
    }

    /// Takes in a Fitness Machine Status event. Returns the change the app has to follow, if
    /// the event is one.
    pub fn status(&mut self, status: &Status) -> Option<MachineChange> {
        match *status {
            Status::TargetSpeedChanged(speed) => {
                self.speed_target = Some(speed);
                self.speed_epoch = self.speed_epoch.wrapping_add(1);
                Some(MachineChange::Speed(Speed::from_centi_kmh(speed)))
            }
            Status::TargetInclineChanged(incline) => {
                self.incline_target = Some(incline);
                self.incline_uncertain = false;
                self.incline_epoch = self.incline_epoch.wrapping_add(1);
                Some(MachineChange::Incline(Incline::from_deci_percent(incline)))
            }
            Status::StoppedOrPausedByUser(StopKind::Stop) => Some(self.stopped(StopCause::Console)),
            Status::StoppedBySafetyKey => Some(self.stopped(StopCause::SafetyKey)),
            Status::Reset => {
                self.incline_target = None;
                self.incline_epoch = self.incline_epoch.wrapping_add(1);
                Some(self.stopped(StopCause::Reset))
            }
            Status::StoppedOrPausedByUser(StopKind::Pause) => {
                self.forget_speed_target();
                self.motion = Motion::Paused;
                Some(MachineChange::Paused)
            }
            Status::StartedOrResumedByUser => {
                self.started();
                Some(MachineChange::Started)
            }
            // Handled by the session; the picture of the belt does not change.
            Status::ControlPermissionLost => None,
        }
    }

    fn stopped(&mut self, cause: StopCause) -> MachineChange {
        self.forget_speed_target();
        self.motion = Motion::Stopped;
        MachineChange::Stopped(cause)
    }

    /// A machine may send no data while its belt stands. After a stop or pause the last speed it
    /// reported then says nothing about the belt that starts now: it is forgotten until the
    /// machine reports again. A belt that runs already keeps it, so it does not matter which
    /// comes first, the event or the answer to the command. A target announced since the halt
    /// stays: it was set on the console, and the belt goes there.
    const fn started(&mut self) {
        if matches!(self.motion, Motion::Stopped | Motion::Paused) {
            self.measured_speed = None;
        }
        self.motion = Motion::Running;
    }

    /// After a stop or pause the speed the machine will run at next is its own business; the
    /// old target is no longer something to show or to ramp from.
    fn forget_speed_target(&mut self) {
        self.speed_target = None;
        self.speed_epoch = self.speed_epoch.wrapping_add(1);
    }

    /// Takes in Treadmill Data. Fields the packet does not carry keep their last value.
    pub fn data(&mut self, data: &TreadmillData) {
        if let Some(speed) = data.instantaneous_speed {
            self.measured_speed = Some(speed);
        }
        if let Some(inclination) = data.inclination
            && inclination.inclination != SINT16_NOT_AVAILABLE
        {
            self.measured_incline = Some(inclination.inclination);
        }
    }

    /// Call before writing a speed target; pass the ticket to [`Self::speed_accepted`].
    #[must_use]
    pub const fn speed_ticket(&self) -> WriteTicket {
        WriteTicket {
            epoch: self.speed_epoch,
        }
    }

    /// Call before writing an incline target; pass the ticket to [`Self::incline_accepted`].
    #[must_use]
    pub const fn incline_ticket(&self) -> WriteTicket {
        WriteTicket {
            epoch: self.incline_epoch,
        }
    }

    /// The machine confirmed the app's speed write. Returns `false`, and keeps what the machine
    /// announced, if the console changed the speed after the ticket was taken (rule 4).
    pub fn speed_accepted(&mut self, ticket: WriteTicket, speed: BoundedSpeed) -> bool {
        if ticket.epoch != self.speed_epoch {
            return false;
        }
        self.speed_target = Some(speed.centi_kmh());
        true
    }

    /// The app's speed write was not answered: what target the machine holds is not known, so
    /// the next step starts from the belt speed it reports.
    pub const fn speed_unanswered(&mut self, ticket: WriteTicket) {
        if ticket.epoch == self.speed_epoch {
            self.speed_target = None;
        }
    }

    /// The machine confirmed the app's incline write. As [`Self::speed_accepted`].
    pub fn incline_accepted(&mut self, ticket: WriteTicket, incline: BoundedIncline) -> bool {
        if ticket.epoch != self.incline_epoch {
            return false;
        }
        self.incline_target = Some(incline.deci_percent());
        self.incline_uncertain = false;
        true
    }

    /// The app's incline write was not answered: what target the machine holds is not known.
    /// As [`Self::speed_unanswered`], and remembered ([`Self::incline_uncertain`]): unlike the
    /// belt, a deck may still report the incline it is leaving.
    pub const fn incline_unanswered(&mut self, ticket: WriteTicket) {
        if ticket.epoch == self.incline_epoch {
            self.incline_target = None;
            self.incline_uncertain = true;
        }
    }

    /// The machine confirmed the app's Stop command.
    pub fn stop_confirmed(&mut self) {
        self.forget_speed_target();
        self.motion = Motion::Stopped;
    }

    /// The machine confirmed the app's Pause command.
    pub fn pause_confirmed(&mut self) {
        self.forget_speed_target();
        self.motion = Motion::Paused;
    }

    /// The belt stands after a Pause the machine did not confirm. What target it holds is a
    /// question of its own: one set since the pause stays.
    pub const fn paused_unconfirmed(&mut self) {
        self.motion = Motion::Paused;
    }

    /// The machine confirmed the app's Start or Resume command, or did not answer it: from here
    /// on the belt runs as soon as it reports a speed.
    pub const fn start_confirmed(&mut self) {
        self.started();
    }

    /// The link dropped: nothing about the machine is known any more, and every ticket taken
    /// before is stale.
    pub const fn link_lost(&mut self) {
        *self = Self {
            speed_epoch: self.speed_epoch.wrapping_add(1),
            incline_epoch: self.incline_epoch.wrapping_add(1),
            ..Self::new()
        };
    }
}

impl Default for Follower {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use fennecpace_ftms::codec::treadmill_data::Inclination;

    use super::*;
    use crate::safety::caps::{
        InclineBounds, InclineLimits, SpeedBounds, SpeedGrid, SpeedLimits, UserCaps,
    };

    fn bounded(speed: u16) -> BoundedSpeed {
        let caps = UserCaps::new(Speed::from_centi_kmh(2000), Incline::ZERO);
        let bounds = SpeedLimits::new(100, 2000, 10)
            .ok()
            .and_then(|limits| SpeedBounds::new(limits, &caps, SpeedGrid::Increment).ok());
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        bounds.at_or_below(speed)
    }

    fn bounded_incline(incline: i16) -> BoundedIncline {
        let caps = UserCaps::new(Speed::ZERO, Incline::from_deci_percent(150));
        let bounds = InclineLimits::new(0, 150, 5)
            .ok()
            .and_then(|limits| InclineBounds::new(limits, &caps).ok());
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        bounds.resolve(Incline::from_deci_percent(incline)).target
    }

    #[test]
    fn rule_4_console_speed_change_replaces_the_known_target() {
        let mut follower = Follower::new();
        let ticket = follower.speed_ticket();
        assert!(follower.speed_accepted(ticket, bounded(900)));
        let change = follower.status(&Status::TargetSpeedChanged(1200));
        assert_eq!(
            change,
            Some(MachineChange::Speed(Speed::from_centi_kmh(1200)))
        );
        assert!(change.is_some_and(|c| c.overrides_speed() && !c.overrides_incline()));
        assert_eq!(follower.speed_target(), Some(Speed::from_centi_kmh(1200)));
    }

    #[test]
    fn rule_4_app_write_confirmed_after_a_console_change_does_not_win() {
        let mut follower = Follower::new();
        let ticket = follower.speed_ticket();
        follower.status(&Status::TargetSpeedChanged(1200));
        assert!(!follower.speed_accepted(ticket, bounded(900)));
        assert_eq!(follower.speed_target(), Some(Speed::from_centi_kmh(1200)));

        let ticket = follower.incline_ticket();
        follower.status(&Status::TargetInclineChanged(30));
        assert!(!follower.incline_accepted(ticket, bounded_incline(10)));
        assert_eq!(
            follower.incline_target(),
            Some(Incline::from_deci_percent(30))
        );
        // A fresh ticket works again.
        let ticket = follower.incline_ticket();
        assert!(follower.incline_accepted(ticket, bounded_incline(10)));
        assert_eq!(
            follower.incline_target(),
            Some(Incline::from_deci_percent(10))
        );
    }

    #[test]
    fn stop_events_clear_the_speed_target_and_keep_the_incline() {
        for (status, cause) in [
            (
                Status::StoppedOrPausedByUser(StopKind::Stop),
                StopCause::Console,
            ),
            (Status::StoppedBySafetyKey, StopCause::SafetyKey),
        ] {
            let mut follower = Follower::new();
            follower.status(&Status::TargetSpeedChanged(1200));
            follower.status(&Status::TargetInclineChanged(30));
            let change = follower.status(&status);
            assert_eq!(change, Some(MachineChange::Stopped(cause)));
            assert!(change.is_some_and(|c| c.overrides_speed() && !c.overrides_incline()));
            assert_eq!(follower.speed_target(), None);
            assert_eq!(
                follower.incline_target(),
                Some(Incline::from_deci_percent(30))
            );
            assert_eq!(follower.motion(), Motion::Stopped);
        }
    }

    #[test]
    fn reset_clears_both_targets() {
        let mut follower = Follower::new();
        follower.status(&Status::TargetSpeedChanged(1200));
        follower.status(&Status::TargetInclineChanged(30));
        let change = follower.status(&Status::Reset);
        assert_eq!(change, Some(MachineChange::Stopped(StopCause::Reset)));
        assert!(change.is_some_and(|c| c.overrides_speed() && c.overrides_incline()));
        assert_eq!(follower.speed_target(), None);
        assert_eq!(follower.incline_target(), None);
    }

    #[test]
    fn pause_and_start_are_followed() {
        let mut follower = Follower::new();
        assert_eq!(follower.motion(), Motion::Unknown);
        follower.status(&Status::TargetSpeedChanged(1200));
        let change = follower.status(&Status::StoppedOrPausedByUser(StopKind::Pause));
        assert_eq!(change, Some(MachineChange::Paused));
        assert!(change.is_some_and(|c| c.overrides_speed()));
        assert_eq!(follower.motion(), Motion::Paused);
        assert_eq!(follower.speed_target(), None);
        let change = follower.status(&Status::StartedOrResumedByUser);
        assert_eq!(change, Some(MachineChange::Started));
        assert!(change.is_some_and(|c| !c.overrides_speed()));
        assert_eq!(follower.motion(), Motion::Running);
        assert_eq!(follower.status(&Status::ControlPermissionLost), None);
    }

    #[test]
    fn data_updates_measured_values_and_keeps_absent_fields() {
        let mut follower = Follower::new();
        assert!(!follower.belt_moving());
        follower.data(&TreadmillData {
            instantaneous_speed: Some(850),
            inclination: Some(Inclination {
                inclination: -15,
                ramp_angle: SINT16_NOT_AVAILABLE,
            }),
            ..TreadmillData::default()
        });
        assert_eq!(follower.measured_speed(), Some(Speed::from_centi_kmh(850)));
        assert_eq!(
            follower.measured_incline(),
            Some(Incline::from_deci_percent(-15))
        );
        assert!(follower.belt_moving());
        // A packet without those fields, and "not available", change nothing.
        follower.data(&TreadmillData::default());
        follower.data(&TreadmillData {
            inclination: Some(Inclination {
                inclination: SINT16_NOT_AVAILABLE,
                ramp_angle: 0,
            }),
            ..TreadmillData::default()
        });
        assert_eq!(follower.measured_speed(), Some(Speed::from_centi_kmh(850)));
        assert_eq!(
            follower.measured_incline(),
            Some(Incline::from_deci_percent(-15))
        );
        assert!(follower.belt_running());
        // A belt that was stopped but still slows down moves without running.
        follower.status(&Status::StoppedOrPausedByUser(StopKind::Stop));
        assert!(follower.belt_moving() && !follower.belt_running());
        // Started again, it runs once the machine reports a speed, not before.
        follower.status(&Status::StartedOrResumedByUser);
        assert!(!follower.belt_moving() && !follower.belt_running());
        follower.data(&TreadmillData {
            instantaneous_speed: Some(100),
            ..TreadmillData::default()
        });
        assert!(follower.belt_running());
        follower.data(&TreadmillData {
            instantaneous_speed: Some(0),
            ..TreadmillData::default()
        });
        assert!(!follower.belt_moving() && !follower.belt_running());
        // Measured values never become a target to show (rule 7).
        assert_eq!(follower.speed_target(), None);
    }

    #[test]
    fn confirmed_commands_update_motion() {
        let mut follower = Follower::new();
        let ticket = follower.speed_ticket();
        follower.speed_accepted(ticket, bounded(900));
        follower.start_confirmed();
        assert_eq!(follower.motion(), Motion::Running);
        assert_eq!(follower.speed_target(), Some(Speed::from_centi_kmh(900)));
        follower.pause_confirmed();
        assert_eq!(follower.motion(), Motion::Paused);
        assert_eq!(follower.speed_target(), None);
        follower.stop_confirmed();
        assert_eq!(follower.motion(), Motion::Stopped);
    }

    #[test]
    fn start_after_a_halt_forgets_the_old_speed_once() {
        let moving = |speed| TreadmillData {
            instantaneous_speed: Some(speed),
            ..TreadmillData::default()
        };
        for paused in [false, true] {
            for command_first in [false, true] {
                let mut follower = Follower::new();
                follower.start_confirmed();
                follower.data(&moving(794));
                if paused {
                    follower.pause_confirmed();
                } else {
                    follower.stop_confirmed();
                }
                // Announced by the halted machine: stays.
                follower.status(&Status::TargetSpeedChanged(10));
                if command_first {
                    follower.start_confirmed();
                } else {
                    follower.status(&Status::StartedOrResumedByUser);
                }
                assert_eq!(follower.measured_speed(), None);
                assert_eq!(follower.speed_target(), Some(Speed::from_centi_kmh(10)));
                assert_eq!(follower.motion(), Motion::Running);
                // The other message about the same start does not take the new speed away.
                follower.data(&moving(81));
                if command_first {
                    follower.status(&Status::StartedOrResumedByUser);
                } else {
                    follower.start_confirmed();
                }
                assert_eq!(follower.measured_speed(), Some(Speed::from_centi_kmh(81)));
                assert!(follower.belt_running());
            }
        }
    }

    #[test]
    fn start_on_a_running_belt_keeps_its_speed_and_target() {
        let mut follower = Follower::new();
        follower.start_confirmed();
        follower.data(&TreadmillData {
            instantaneous_speed: Some(803),
            ..TreadmillData::default()
        });
        let ticket = follower.speed_ticket();
        follower.speed_accepted(ticket, bounded(800));
        follower.start_confirmed();
        follower.status(&Status::StartedOrResumedByUser);
        assert_eq!(follower.measured_speed(), Some(Speed::from_centi_kmh(803)));
        assert_eq!(follower.speed_target(), Some(Speed::from_centi_kmh(800)));
    }

    #[test]
    fn unanswered_incline_write_leaves_the_target_unknown_until_the_machine_says_one() {
        let level = Some(Incline::ZERO);
        let mut follower = Follower::new();
        let ticket = follower.incline_ticket();
        assert!(follower.incline_accepted(ticket, bounded_incline(0)));
        assert!(!follower.incline_uncertain());

        // Not answered: the old target is not known to hold any more.
        follower.incline_unanswered(follower.incline_ticket());
        assert_eq!(follower.incline_target(), None);
        assert!(follower.incline_uncertain());
        // What the deck reports meanwhile does not settle it.
        follower.data(&TreadmillData {
            inclination: Some(Inclination {
                inclination: 0,
                ramp_angle: 0,
            }),
            ..TreadmillData::default()
        });
        assert_eq!(follower.measured_incline(), level);
        assert!(follower.incline_uncertain());

        // An accepted write settles it.
        let ticket = follower.incline_ticket();
        assert!(follower.incline_accepted(ticket, bounded_incline(10)));
        assert!(!follower.incline_uncertain());
        // So does an announcement, and so does a new link.
        follower.incline_unanswered(follower.incline_ticket());
        follower.status(&Status::TargetInclineChanged(30));
        assert!(!follower.incline_uncertain());
        follower.incline_unanswered(follower.incline_ticket());
        follower.link_lost();
        assert!(!follower.incline_uncertain());

        // A write the console overtook says nothing: the machine's own target stands (rule 4).
        let stale = follower.incline_ticket();
        follower.status(&Status::TargetInclineChanged(30));
        follower.incline_unanswered(stale);
        assert_eq!(
            follower.incline_target(),
            Some(Incline::from_deci_percent(30))
        );
        assert!(!follower.incline_uncertain());
    }

    #[test]
    fn link_loss_forgets_everything_and_invalidates_tickets() {
        let mut follower = Follower::new();
        follower.status(&Status::TargetSpeedChanged(1200));
        follower.data(&TreadmillData {
            instantaneous_speed: Some(850),
            ..TreadmillData::default()
        });
        let speed = follower.speed_ticket();
        let incline = follower.incline_ticket();
        follower.link_lost();
        assert_eq!(follower.speed_target(), None);
        assert_eq!(follower.measured_speed(), None);
        assert_eq!(follower.motion(), Motion::Unknown);
        assert!(!follower.speed_accepted(speed, bounded(900)));
        assert!(!follower.incline_accepted(incline, bounded_incline(10)));
        assert_eq!(follower.speed_target(), None);
    }
}
