//! The write gate: link loss, reconnect confirmation, and the only way to a belt-moving command
//! (safety rule 3).
//!
//! Rule 3: after a reconnect **no target is written** until it is clear that the run goes on.
//! Either the belt itself says so: it still runs at about the speed it had when the link
//! dropped ([`LinkGate::carry_on`], described below). Or the user confirms, and the
//! confirmation shows what will be sent. There is exactly one exception, also described below:
//! a Stop the user asked for may lower the belt speed before that.
//!
//! How that is guaranteed rather than merely checked:
//!
//! - The commands that can move the belt or the deck (Set Target Speed, Set Target Inclination,
//!   Start or Resume) are built in exactly two functions, [`LinkGate::authorize`] and
//!   [`LinkGate::authorize_reduction`], and nowhere else in this crate.
//! - `authorize` returns an [`AuthorizedWrite`] only while the gate is [`GateState::Open`]. The
//!   type has a private field, so no other module can make one.
//! - `authorize_reduction` is the exception. It can build one kind of request only, Set Target
//!   Speed, and only under the conditions listed below.
//! - Its input is a [`BeltWrite`], which carries [`BoundedSpeed`] or [`BoundedIncline`]. Those
//!   are made only by the bounds in [`crate::safety::caps`], so a value that reaches the gate is
//!   already inside the machine range and the user caps (rule 2).
//! - The controller in [`crate::control::belt`] owns the FTMS session privately and can obtain
//!   an FTMS request only from an `AuthorizedWrite` or a [`SafeCommand`]; it does not name the
//!   FTMS request type at all. A test in that module checks this against the source text.
//!
//! [`SafeCommand`] covers what cannot speed the belt up: Request Control, Stop, Pause and Reset.
//! Stopping or pausing the belt is never held back by a missing confirmation. Reset is part of
//! a control test; the controller sends it only with the gate open and the belt standing.
//!
//! # Carrying on without a confirmation
//!
//! A person running fast cannot read and answer a question, and the belt goes on under them
//! whatever the app does. So the gate opens by itself if nothing happened at the machine during
//! the dropout. [`LinkGate::carry_on`] decides it from the first belt speeds the machine reports
//! on the new link, and opens the gate only if all of this holds:
//!
//! - the belt was running when the link dropped, with the gate open ([`BeltBefore`]);
//! - the belt runs now, and its speed lies between what it had and what it was last told, give
//!   or take [`CARRY_ON_SPEED`]; the same for the incline, where it is known, with
//!   [`CARRY_ON_INCLINE`];
//! - the belt is not slowing down from one report to the next: it may have been stopped a
//!   moment before the link came back;
//! - no Stop is latched.
//!
//! Otherwise (the belt stands, or somebody changed it meanwhile) the user is asked. Carrying on
//! requests what the confirmation would have offered, clamped and ramped like every request.
//!
//! # The exception to rule 3: a latched Stop may reduce the speed
//!
//! A Stop the user asked for is never lost. If it could not be carried out, because the link
//! was down, the reconnect confirmation was pending, or the link dropped while the belt was
//! being stopped, the controller latches it here with [`LinkGate::latch_stop`]. As soon as the
//! link is usable again the stop is carried out without waiting for the confirmation. On a
//! machine with its own Stop that is the [`SafeCommand`], which never needed the gate. On a
//! machine without one the speed is ramped down to the machine minimum, and those speed writes
//! are what [`LinkGate::authorize_reduction`] lets through.
//!
//! `authorize_reduction` returns an [`AuthorizedWrite`] only if all of this holds:
//!
//! - the link is usable ([`GateState::AwaitingConfirmation`] or [`GateState::Open`]);
//! - a Stop is latched;
//! - the write is a speed target (an incline change and Start or Resume are refused whatever
//!   the state);
//! - the machine has reported its belt speed on this link, and the target is not above it.
//!
//! So an unconfirmed write can slow the belt and can never speed it up, move the deck or start
//! it. Everything else still waits for the confirmation. Pause is not latched.
//!
//! That includes setting the deck level after the Stop
//! ([`ControlConfig::level_after_stop`](crate::control::belt::ControlConfig::level_after_stop)).
//! The latched Stop leaves the deck where it is. The controller offers the levelling in the
//! reconnect confirmation, and writes it only after the user confirmed: through
//! [`LinkGate::authorize`] with the gate open, like every incline target. The gate has no part
//! in that offer and no path for it.
//!
//! The latch does not last: [`LATCHED_STOP_EXPIRY`] after it was set, a Stop that still waits
//! is dropped and nothing is written for it. The gate keeps the clock
//! ([`LinkGate::latch_elapsed`], [`LinkGate::latch_expired`]); the controller feeds it while
//! the Stop waits and releases the latch once it has run out. The clock is not restarted by
//! the link coming and going, only by the user asking for Stop again or by a link loss that
//! interrupts a stop already being written.
//!
//! While a Stop is latched the gate keeps no [`Proposal`]: after the stop no old target is
//! offered again.
//!
//! The gate also remembers what the app was pursuing when the link dropped, as a
//! [`Proposal`]. It is only ever shown to the user and, if they confirm, fed back in as a new
//! request: clamped against the limits of the machine now connected and ramped from its current
//! speed. Nothing pending survives a link loss.

use std::time::Duration;

use fennecpace_ftms::codec::control_point::{Request, StopKind};

use crate::safety::caps::{BoundedIncline, BoundedSpeed};
use crate::units::{Incline, Speed};

/// Whether belt-moving commands may be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateState {
    /// No usable link. Nothing can be written.
    Down,
    /// Reconnected after a link loss; the user has not confirmed yet (rule 3).
    AwaitingConfirmation,
    /// Writes are allowed.
    Open,
}

/// Why [`LinkGate::authorize`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateClosed {
    /// The link is down.
    LinkDown,
    /// The link is back but the user has not confirmed (rule 3).
    AwaitingConfirmation,
}

/// How far the belt speed may lie outside what it was before a dropout for the run to carry on,
/// in 0.01 km/h. Covers a machine that counts in miles and rounds.
// A choice, not a measurement.
pub const CARRY_ON_SPEED: u16 = 30;

/// As [`CARRY_ON_SPEED`], for the incline, in 0.1 %.
// A choice, not a measurement.
pub const CARRY_ON_INCLINE: i16 = 5;

/// How much slower than in the report before a belt may be that holds its speed, 0.01 km/h.
const STEADY: u16 = 5;

/// What the belt was doing when the link dropped: the values it can have now if nobody touched
/// it. It may have been on its way from the speed it reported to the target it was told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BeltBefore {
    speed: (Speed, Speed),
    incline: Option<(Incline, Incline)>,
}

impl BeltBefore {
    /// `measured` are the last reported values, `targets` every target the machine may hold:
    /// the last one it accepted, and one that was on its way when the link dropped.
    #[must_use]
    pub fn new(
        measured: (Speed, Option<Incline>),
        targets: &[(Option<Speed>, Option<Incline>)],
    ) -> Self {
        let mut speed = (measured.0, measured.0);
        let mut incline = measured.1.map(|incline| (incline, incline));
        for (target_speed, target_incline) in targets {
            if let Some(target) = *target_speed {
                speed = (speed.0.min(target), speed.1.max(target));
            }
            if let (Some((low, high)), Some(target)) = (incline, *target_incline) {
                incline = Some((low.min(target), high.max(target)));
            }
        }
        Self { speed, incline }
    }

    /// Whether the belt, reporting `speed` and `incline` now, runs on as it did.
    #[must_use]
    pub fn runs_on(&self, speed: Speed, incline: Option<Incline>) -> bool {
        let low = self.speed.0.centi_kmh().saturating_sub(CARRY_ON_SPEED);
        let high = self.speed.1.centi_kmh().saturating_add(CARRY_ON_SPEED);
        let speed_kept = speed > Speed::ZERO && (low..=high).contains(&speed.centi_kmh());
        let incline_kept = match (self.incline, incline) {
            (Some((low, high)), Some(now)) => {
                let low = low.deci_percent().saturating_sub(CARRY_ON_INCLINE);
                let high = high.deci_percent().saturating_add(CARRY_ON_INCLINE);
                (low..=high).contains(&now.deci_percent())
            }
            _ => true,
        };
        speed_kept && incline_kept
    }
}

/// How long a latched Stop stays valid while it waits for the link.
///
/// A link that drops next to the machine returns within seconds. After a minute the person on
/// the belt has dealt with it by hand, and may have restarted it on purpose: a Stop arriving
/// then would be a surprise brake, not the stop they asked for.
// A choice, not a measurement.
pub const LATCHED_STOP_EXPIRY: Duration = Duration::from_secs(60);

/// Why [`LinkGate::authorize_reduction`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReductionRefused {
    /// The link is down. Nothing can be written.
    LinkDown,
    /// No Stop is latched, so the exception to rule 3 does not apply.
    NoStopLatched,
    /// An incline change is never part of stopping the belt.
    Incline,
    /// Start or Resume is never part of stopping the belt.
    Start,
    /// The machine has not reported a belt speed on this link, so the target cannot be shown
    /// to be a reduction.
    SpeedUnknown,
    /// The target is above the belt speed the machine reports.
    AboveMeasured,
}

/// What the app would send if the user confirms after a reconnect, as raw requests. They are
/// resolved against the current machine's limits before being shown or used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Proposal {
    /// Speed the app was pursuing, if any.
    pub speed: Option<Speed>,
    /// Incline the app was pursuing, if any.
    pub incline: Option<Incline>,
}

impl Proposal {
    /// Whether confirming would send nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.speed.is_none() && self.incline.is_none()
    }
}

/// A command that can move the belt or the deck, before authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BeltWrite {
    /// Set the target speed.
    Speed(BoundedSpeed),
    /// Set the target incline.
    Incline(BoundedIncline),
    /// Start or resume the belt.
    Start,
}

/// Proof that the gate was open when a [`BeltWrite`] was presented. Holds the FTMS request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AuthorizedWrite {
    request: Request,
}

impl AuthorizedWrite {
    /// The FTMS request to submit.
    #[must_use]
    pub const fn request(&self) -> Request {
        self.request
    }
}

/// A command that needs no gate because it cannot speed the belt up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SafeCommand {
    /// Ask the machine for control permission.
    RequestControl,
    /// Stop the belt (safety rule 8).
    Stop,
    /// Pause the belt (safety rule 8).
    Pause,
    /// Reset the machine: it stops the belt if it runs, and control is lost. The deck may go
    /// level. The controller sends it only while the belt stands and the gate is open.
    Reset,
}

impl SafeCommand {
    /// The FTMS request to submit.
    #[must_use]
    pub const fn request(self) -> Request {
        match self {
            Self::RequestControl => Request::RequestControl,
            Self::Stop => Request::StopOrPause(StopKind::Stop),
            Self::Pause => Request::StopOrPause(StopKind::Pause),
            Self::Reset => Request::Reset,
        }
    }
}

/// The write gate. See the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkGate {
    state: GateState,
    /// Whether a link was ever usable. The first connection opens the gate directly: there is
    /// nothing from an earlier link that could be sent.
    had_link: bool,
    proposal: Proposal,
    /// What the belt did when the link dropped, until it is decided whether the run carries on.
    before: Option<BeltBefore>,
    /// The last belt speed reported on the new link, until that is decided.
    seen: Option<Speed>,
    /// A Stop the user asked for is waiting to be carried out or is being carried out. The
    /// condition for the exception to rule 3, see the module documentation.
    stop_latched: bool,
    /// Time left until the latched Stop expires. Meaningful only while `stop_latched`.
    stop_expires_in: Duration,
}

impl LinkGate {
    /// A closed gate: no link yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: GateState::Down,
            had_link: false,
            proposal: Proposal {
                speed: None,
                incline: None,
            },
            before: None,
            seen: None,
            stop_latched: false,
            stop_expires_in: Duration::ZERO,
        }
    }

    /// The current state.
    #[must_use]
    pub const fn state(&self) -> GateState {
        self.state
    }

    /// Why writes are refused right now, or `None` while the gate is open.
    #[must_use]
    pub const fn closed(&self) -> Option<GateClosed> {
        match self.state {
            GateState::Down => Some(GateClosed::LinkDown),
            GateState::AwaitingConfirmation => Some(GateClosed::AwaitingConfirmation),
            GateState::Open => None,
        }
    }

    /// What confirming would send.
    #[must_use]
    pub const fn proposal(&self) -> Proposal {
        self.proposal
    }

    /// The link dropped. Closes the gate and records what the app was pursuing. If the gate was
    /// already closed, the existing proposal is kept. While a Stop is latched nothing is
    /// recorded.
    ///
    /// `belt` is what the belt was doing, if it was running and the run may carry on by itself
    /// ([`Self::carry_on`]). As the proposal, it is kept if the link drops again before that
    /// was decided.
    pub const fn link_lost(&mut self, pursued: Proposal, belt: Option<BeltBefore>) {
        if matches!(self.state, GateState::Open) && !self.stop_latched {
            self.proposal = pursued;
            self.before = belt;
        }
        self.seen = None;
        self.state = GateState::Down;
    }

    /// Latches a Stop the user asked for that cannot be carried out, or finished, right now.
    /// Until [`Self::release_stop`] it permits [`Self::authorize_reduction`], and the gate
    /// keeps no proposal: once the belt was stopped, no old target is offered again.
    ///
    /// Every call starts the expiry clock afresh ([`LATCHED_STOP_EXPIRY`]): call it when the
    /// user asks for Stop, or when a link loss interrupts a stop that was being written, not
    /// when the link merely comes or goes while the Stop waits.
    ///
    /// Returns whether the Stop is latched. Before the first link it is not: the app never
    /// controlled this machine, so there is nothing of its own to stop.
    pub const fn latch_stop(&mut self) -> bool {
        if self.had_link {
            self.stop_latched = true;
            self.before = None;
            self.stop_expires_in = LATCHED_STOP_EXPIRY;
            self.proposal = Proposal {
                speed: None,
                incline: None,
            };
        }
        self.stop_latched
    }

    /// The latched Stop was carried out as far as it can be, or the machine reported the belt
    /// stopped. Ends the exception to rule 3.
    pub const fn release_stop(&mut self) {
        self.stop_latched = false;
    }

    /// Whether a Stop is latched.
    #[must_use]
    pub const fn stop_latched(&self) -> bool {
        self.stop_latched
    }

    /// Time passed while the latched Stop waited. Any span is fine, including zero and
    /// `Duration::MAX`. Does nothing without a latch.
    pub const fn latch_elapsed(&mut self, span: Duration) {
        if self.stop_latched {
            self.stop_expires_in = self.stop_expires_in.saturating_sub(span);
        }
    }

    /// Whether a Stop is latched and [`LATCHED_STOP_EXPIRY`] of waiting has passed since. The
    /// owner of the gate then releases it with [`Self::release_stop`] and writes nothing.
    #[must_use]
    pub const fn latch_expired(&self) -> bool {
        self.stop_latched && self.stop_expires_in.is_zero()
    }

    /// The FTMS session is ready on a new link. The first time, the gate opens; after any link
    /// loss it waits for the user (rule 3). Returns the new state.
    pub fn link_ready(&mut self) -> GateState {
        if self.state == GateState::Down {
            if self.had_link {
                self.state = GateState::AwaitingConfirmation;
            } else {
                self.state = GateState::Open;
                // Requests made before the first connection were refused, not deferred.
                self.proposal = Proposal::default();
            }
            self.had_link = true;
        }
        self.state
    }

    /// Whether the link is back and it is still open if the run carries on by itself: the
    /// machine has not reported its belt speed yet.
    #[must_use]
    pub const fn may_carry_on(&self) -> bool {
        matches!(self.state, GateState::AwaitingConfirmation)
            && self.before.is_some()
            && !self.stop_latched
    }

    /// The run does not carry on by itself: something was changed at the machine, or it does
    /// not say what the belt does. From here on only the user's answer opens the gate.
    pub const fn ask_first(&mut self) {
        self.before = None;
    }

    /// The machine reported its belt on the new link. Opens the gate and returns what to
    /// request now if the belt runs on as it did before the dropout, see the module
    /// documentation. `None` while that is not decided ([`Self::may_carry_on`]), and once the
    /// belt was seen to do something else: then the user has to answer.
    pub fn carry_on(&mut self, speed: Speed, incline: Option<Incline>) -> Option<Proposal> {
        if self.state == GateState::Down {
            // A report that comes while the new link is still being set up counts against
            // carrying on only: a belt it shows standing, or changed, does not carry on once
            // the link is ready.
            if self
                .before
                .is_some_and(|before| !before.runs_on(speed, incline))
            {
                self.before = None;
            }
            return None;
        }
        if !self.may_carry_on() {
            return None;
        }
        if !self.before?.runs_on(speed, incline) {
            self.before = None;
            return None;
        }
        let last = self.seen.replace(speed)?;
        if speed.centi_kmh().saturating_add(STEADY) < last.centi_kmh() {
            return None;
        }
        self.before = None;
        self.state = GateState::Open;
        Some(std::mem::take(&mut self.proposal))
    }

    /// Records a speed request made while the gate is closed, so the confirmation shows the
    /// latest one. Ignored while the gate is open and while a Stop is latched.
    pub fn propose_speed(&mut self, speed: Speed) {
        if self.state != GateState::Open && !self.stop_latched {
            self.proposal.speed = Some(speed);
        }
    }

    /// Records an incline request made while the gate is closed. Ignored while it is open and
    /// while a Stop is latched.
    pub fn propose_incline(&mut self, incline: Incline) {
        if self.state != GateState::Open && !self.stop_latched {
            self.proposal.incline = Some(incline);
        }
    }

    /// Forgets the proposed speed, after the user asked to stop: confirming a reconnect must
    /// not speed the belt up again.
    pub fn withdraw_speed(&mut self) {
        self.proposal.speed = None;
    }

    /// The user answered the reconnect confirmation. Opens the gate and returns what to request
    /// now: the proposal if `resume`, nothing otherwise. `None` if no confirmation was pending.
    pub fn confirm(&mut self, resume: bool) -> Option<Proposal> {
        if self.state != GateState::AwaitingConfirmation {
            return None;
        }
        self.state = GateState::Open;
        self.before = None;
        let proposal = std::mem::take(&mut self.proposal);
        Some(if resume {
            proposal
        } else {
            Proposal::default()
        })
    }

    /// Where a belt-moving FTMS request is built. The only other place is
    /// [`Self::authorize_reduction`].
    ///
    /// # Errors
    ///
    /// [`GateClosed`] unless the gate is [`GateState::Open`].
    pub const fn authorize(&self, write: BeltWrite) -> Result<AuthorizedWrite, GateClosed> {
        if let Some(closed) = self.closed() {
            return Err(closed);
        }
        Ok(AuthorizedWrite {
            request: match write {
                BeltWrite::Speed(speed) => Request::SetTargetSpeed(speed.centi_kmh()),
                BeltWrite::Incline(incline) => {
                    Request::SetTargetInclination(incline.deci_percent())
                }
                BeltWrite::Start => Request::StartOrResume,
            },
        })
    }

    /// The exception to rule 3: authorizes a speed target before the reconnect confirmation,
    /// if it carries out a latched Stop and does not raise the belt speed. See the module
    /// documentation.
    ///
    /// `measured` is the belt speed the machine reported last on this link, or `None` if it
    /// has not reported one. It is the ceiling: a target above it is refused.
    ///
    /// # Errors
    ///
    /// [`ReductionRefused`] if the link is down, no Stop is latched, the write is not a speed
    /// target, the belt speed is unknown, or the target is above the belt speed.
    pub const fn authorize_reduction(
        &self,
        write: BeltWrite,
        measured: Option<Speed>,
    ) -> Result<AuthorizedWrite, ReductionRefused> {
        if matches!(self.state, GateState::Down) {
            return Err(ReductionRefused::LinkDown);
        }
        if !self.stop_latched {
            return Err(ReductionRefused::NoStopLatched);
        }
        let speed = match write {
            BeltWrite::Speed(speed) => speed,
            BeltWrite::Incline(_) => return Err(ReductionRefused::Incline),
            BeltWrite::Start => return Err(ReductionRefused::Start),
        };
        let Some(ceiling) = measured else {
            return Err(ReductionRefused::SpeedUnknown);
        };
        if speed.centi_kmh() > ceiling.centi_kmh() {
            return Err(ReductionRefused::AboveMeasured);
        }
        Ok(AuthorizedWrite {
            request: Request::SetTargetSpeed(speed.centi_kmh()),
        })
    }
}

impl Default for LinkGate {
    fn default() -> Self {
        Self::new()
    }
}

/// The longest pause between two attempts to get the treadmill back during a run, however many
/// have failed: the person is on the belt, and the machine is in range.
pub const RUN_RECONNECT_DELAY: Duration = Duration::from_secs(3);

/// Delays between reconnect attempts: doubling from `first` up to `longest`.
///
/// Pure arithmetic; the caller owns the timer and the connection attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReconnectBackoff {
    first: Duration,
    longest: Duration,
    next: Duration,
}

impl ReconnectBackoff {
    /// A backoff that starts at `first` and never waits longer than `longest`. If `first` is
    /// above `longest`, every delay is `longest`.
    #[must_use]
    pub fn new(first: Duration, longest: Duration) -> Self {
        let first = first.min(longest);
        Self {
            first,
            longest,
            next: first,
        }
    }

    /// The delay before the next attempt. Each call doubles the following one, saturating at
    /// the longest delay.
    pub fn next_delay(&mut self) -> Duration {
        let delay = self.next;
        self.next = delay.saturating_mul(2).min(self.longest);
        delay
    }

    /// Starts over after a successful connection.
    pub const fn reset(&mut self) {
        self.next = self.first;
    }
}

impl Default for ReconnectBackoff {
    /// 1 s, 2 s, 4 s ... up to 30 s.
    fn default() -> Self {
        Self::new(Duration::from_secs(1), Duration::from_secs(30))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::caps::{
        InclineBounds, InclineLimits, SpeedBounds, SpeedGrid, SpeedLimits, UserCaps,
    };

    /// A speed write of `speed`, from bounds of 0.00 to 655.35 km/h in steps of 0.01.
    fn speed_write(speed: u16) -> BeltWrite {
        let bounds = SpeedLimits::new(0, u16::MAX, 1).ok().and_then(|limits| {
            let caps = UserCaps::new(Speed::from_centi_kmh(u16::MAX), Incline::ZERO);
            SpeedBounds::new(limits, &caps, SpeedGrid::Increment).ok()
        });
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        BeltWrite::Speed(bounds.at_or_below(speed))
    }

    fn write() -> BeltWrite {
        speed_write(900)
    }

    fn incline_write() -> BeltWrite {
        let caps = UserCaps::new(Speed::ZERO, Incline::from_deci_percent(150));
        let bounds = InclineLimits::new(0, 150, 5)
            .ok()
            .and_then(|limits| InclineBounds::new(limits, &caps).ok());
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        BeltWrite::Incline(bounds.resolve(Incline::ZERO).target)
    }

    fn measured(speed: u16) -> Option<Speed> {
        Some(Speed::from_centi_kmh(speed))
    }

    const fn kmh(centi: u16) -> Speed {
        Speed::from_centi_kmh(centi)
    }

    const fn percent(deci: i16) -> Incline {
        Incline::from_deci_percent(deci)
    }

    /// On its way from 8 to 10 km/h at 2 % when the link dropped.
    fn before() -> BeltBefore {
        BeltBefore::new((kmh(800), Some(percent(20))), &[(Some(kmh(1000)), None)])
    }

    /// A gate after a link loss and a reconnect; 12 km/h were asked for meanwhile.
    fn reconnected(belt: Option<BeltBefore>) -> LinkGate {
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(Proposal::default(), belt);
        gate.propose_speed(kmh(1200));
        gate.link_ready();
        gate
    }

    #[test]
    fn the_belt_runs_on_between_what_it_had_and_what_it_was_told() {
        let runs_on = |speed, incline| before().runs_on(kmh(speed), incline);
        assert!(runs_on(800 - CARRY_ON_SPEED, None));
        assert!(!runs_on(800 - CARRY_ON_SPEED - 1, None));
        assert!(runs_on(1000 + CARRY_ON_SPEED, None));
        assert!(!runs_on(1000 + CARRY_ON_SPEED + 1, None));
        assert!(runs_on(900, Some(percent(20 + CARRY_ON_INCLINE))));
        assert!(!runs_on(900, Some(percent(20 + CARRY_ON_INCLINE + 1))));
        assert!(!runs_on(900, Some(percent(20 - CARRY_ON_INCLINE - 1))));
    }

    #[test]
    fn a_standing_belt_never_runs_on() {
        let crawling = BeltBefore::new((kmh(CARRY_ON_SPEED), None), &[]);
        assert!(crawling.runs_on(kmh(1), None));
        assert!(!crawling.runs_on(Speed::ZERO, None));
        let fastest = BeltBefore::new((kmh(u16::MAX), None), &[]);
        assert!(fastest.runs_on(kmh(u16::MAX), None));
    }

    #[test]
    fn carrying_on_opens_the_gate_and_hands_out_what_was_asked_for() {
        let mut gate = reconnected(Some(before()));
        assert!(gate.may_carry_on());
        assert_eq!(
            gate.authorize(write()),
            Err(GateClosed::AwaitingConfirmation)
        );
        assert_eq!(
            gate.carry_on(kmh(900), None),
            None,
            "one report says little"
        );
        let request = gate.carry_on(kmh(900 - STEADY), None);
        assert_eq!(request.and_then(|r| r.speed), Some(kmh(1200)));
        assert_eq!(gate.state(), GateState::Open);
        assert!(gate.authorize(write()).is_ok());
    }

    #[test]
    fn carrying_on_is_decided_once() {
        let mut gate = reconnected(Some(before()));
        assert_eq!(gate.carry_on(kmh(500), None), None);
        assert_eq!(gate.carry_on(kmh(900), None), None, "now the user is asked");
        assert_eq!(gate.state(), GateState::AwaitingConfirmation);
        assert!(gate.confirm(true).is_some());
    }

    #[test]
    fn a_belt_that_slows_down_does_not_carry_on() {
        let mut gate = reconnected(Some(before()));
        for speed in [1000, 1000 - STEADY - 1, 900, 800, 770, 769] {
            assert_eq!(gate.carry_on(kmh(speed), None), None);
        }
        assert!(!gate.may_carry_on(), "the user is asked");
        assert_eq!(gate.state(), GateState::AwaitingConfirmation);
    }

    #[test]
    fn a_report_of_an_earlier_link_does_not_count() {
        let mut gate = reconnected(Some(before()));
        assert_eq!(gate.carry_on(kmh(900), None), None);
        gate.link_lost(Proposal::default(), None);
        gate.link_ready();
        assert_eq!(gate.carry_on(kmh(900), None), None);
        assert!(gate.carry_on(kmh(900), None).is_some());
    }

    #[test]
    fn nothing_carries_on_without_a_running_belt_or_after_a_stop_or_a_change() {
        let mut gate = reconnected(None);
        assert!(gate.carry_on(kmh(900), None).is_none());
        assert!(gate.carry_on(kmh(900), None).is_none());
        let mut gate = reconnected(Some(before()));
        gate.latch_stop();
        assert!(gate.carry_on(kmh(900), None).is_none());
        assert!(gate.carry_on(kmh(900), None).is_none());
        let mut gate = reconnected(Some(before()));
        gate.ask_first();
        assert!(gate.carry_on(kmh(900), None).is_none());
        assert!(gate.carry_on(kmh(900), None).is_none());
        let mut down = LinkGate::new();
        assert_eq!(down.carry_on(kmh(900), None), None);
    }

    /// A gate after a link loss and a reconnect, with a Stop latched while the link was down.
    fn reconnected_with_latched_stop() -> LinkGate {
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(pursued(), None);
        assert!(gate.latch_stop());
        assert_eq!(gate.link_ready(), GateState::AwaitingConfirmation);
        gate
    }

    fn pursued() -> Proposal {
        Proposal {
            speed: Some(Speed::from_centi_kmh(1670)),
            incline: Some(Incline::from_deci_percent(10)),
        }
    }

    #[test]
    fn nothing_is_authorized_before_the_first_link() {
        let gate = LinkGate::new();
        assert_eq!(gate.state(), GateState::Down);
        assert_eq!(gate.authorize(write()), Err(GateClosed::LinkDown));
        assert_eq!(gate.authorize(BeltWrite::Start), Err(GateClosed::LinkDown));
    }

    #[test]
    fn first_link_opens_the_gate_and_drops_requests_made_before_it() {
        let mut gate = LinkGate::new();
        gate.propose_speed(Speed::from_centi_kmh(1500));
        assert_eq!(gate.link_ready(), GateState::Open);
        assert!(gate.proposal().is_empty());
        assert_eq!(
            gate.authorize(write()).map(|w| w.request()),
            Ok(Request::SetTargetSpeed(900))
        );
        assert_eq!(
            gate.authorize(BeltWrite::Start).map(|w| w.request()),
            Ok(Request::StartOrResume)
        );
    }

    #[test]
    fn rule_3_reconnect_authorizes_nothing_until_the_user_confirms() {
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(pursued(), None);
        assert_eq!(gate.authorize(write()), Err(GateClosed::LinkDown));

        assert_eq!(gate.link_ready(), GateState::AwaitingConfirmation);
        assert_eq!(
            gate.authorize(write()),
            Err(GateClosed::AwaitingConfirmation)
        );
        assert_eq!(
            gate.authorize(BeltWrite::Start),
            Err(GateClosed::AwaitingConfirmation)
        );
        // What would be sent is available to show.
        assert_eq!(gate.proposal(), pursued());

        assert_eq!(gate.confirm(true), Some(pursued()));
        assert_eq!(gate.state(), GateState::Open);
        assert!(gate.authorize(write()).is_ok());
        assert!(gate.proposal().is_empty());
    }

    #[test]
    fn declining_opens_the_gate_and_sends_nothing() {
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(pursued(), None);
        gate.link_ready();
        assert_eq!(gate.confirm(false), Some(Proposal::default()));
        assert_eq!(gate.state(), GateState::Open);
    }

    #[test]
    fn confirm_without_a_pending_confirmation_does_nothing() {
        let mut gate = LinkGate::new();
        assert_eq!(gate.confirm(true), None);
        assert_eq!(gate.state(), GateState::Down);
        gate.link_ready();
        assert_eq!(gate.confirm(true), None);
        gate.link_lost(pursued(), None);
        // Confirming while the link is still down does not open anything.
        assert_eq!(gate.confirm(true), None);
        assert_eq!(gate.state(), GateState::Down);
    }

    #[test]
    fn second_link_loss_before_confirming_keeps_the_proposal_and_the_gate_closed() {
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(pursued(), None);
        gate.link_ready();
        gate.link_lost(Proposal::default(), None);
        assert_eq!(gate.proposal(), pursued());
        assert_eq!(gate.link_ready(), GateState::AwaitingConfirmation);
    }

    #[test]
    fn requests_while_closed_replace_the_proposal_and_stop_withdraws_the_speed() {
        let mut gate = LinkGate::new();
        gate.link_ready();
        // While open, proposals are not recorded.
        gate.propose_speed(Speed::from_centi_kmh(500));
        assert!(gate.proposal().is_empty());
        gate.link_lost(pursued(), None);
        gate.propose_speed(Speed::from_centi_kmh(910));
        gate.propose_incline(Incline::from_deci_percent(25));
        assert_eq!(
            gate.proposal(),
            Proposal {
                speed: Some(Speed::from_centi_kmh(910)),
                incline: Some(Incline::from_deci_percent(25)),
            }
        );
        gate.withdraw_speed();
        assert_eq!(gate.proposal().speed, None);
        assert!(!gate.proposal().is_empty());
    }

    // --- the exception to rule 3: a latched Stop may reduce the speed -----------------------

    #[test]
    fn reduction_path_authorizes_a_speed_at_or_below_the_measured_speed_before_confirmation() {
        let gate = reconnected_with_latched_stop();
        // The normal path stays closed: rule 3 is unchanged for everything else.
        assert_eq!(
            gate.authorize(speed_write(500)),
            Err(GateClosed::AwaitingConfirmation)
        );
        assert_eq!(
            gate.authorize_reduction(speed_write(500), measured(900))
                .map(|w| w.request()),
            Ok(Request::SetTargetSpeed(500))
        );
        // Exactly the measured speed is not an increase.
        assert_eq!(
            gate.authorize_reduction(speed_write(900), measured(900))
                .map(|w| w.request()),
            Ok(Request::SetTargetSpeed(900))
        );
        // The largest values there are.
        assert_eq!(
            gate.authorize_reduction(speed_write(u16::MAX), measured(u16::MAX))
                .map(|w| w.request()),
            Ok(Request::SetTargetSpeed(u16::MAX))
        );
    }

    #[test]
    fn reduction_path_refuses_a_speed_above_the_measured_speed() {
        let gate = reconnected_with_latched_stop();
        // One above the measured speed.
        assert_eq!(
            gate.authorize_reduction(speed_write(901), measured(900)),
            Err(ReductionRefused::AboveMeasured)
        );
        assert_eq!(
            gate.authorize_reduction(speed_write(u16::MAX), measured(900)),
            Err(ReductionRefused::AboveMeasured)
        );
        // A standing belt: every speed above zero would start it.
        assert_eq!(
            gate.authorize_reduction(speed_write(1), measured(0)),
            Err(ReductionRefused::AboveMeasured)
        );
    }

    #[test]
    fn reduction_path_refuses_an_incline_change() {
        let gate = reconnected_with_latched_stop();
        assert_eq!(
            gate.authorize_reduction(incline_write(), measured(900)),
            Err(ReductionRefused::Incline)
        );
        // Also once the user has confirmed: this path never moves the deck.
        let mut gate = gate;
        gate.confirm(false);
        assert_eq!(
            gate.authorize_reduction(incline_write(), measured(900)),
            Err(ReductionRefused::Incline)
        );
    }

    #[test]
    fn incline_is_authorized_only_with_the_gate_open_latched_stop_or_not() {
        // Setting the deck level after a latched Stop is an incline write like any other: no
        // state of the latch lets one through before the user confirmed.
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(pursued(), None);
        gate.latch_stop();
        assert_eq!(gate.authorize(incline_write()), Err(GateClosed::LinkDown));
        gate.link_ready();
        assert_eq!(
            gate.authorize(incline_write()),
            Err(GateClosed::AwaitingConfirmation)
        );
        // The Stop was carried out: still closed.
        gate.release_stop();
        assert_eq!(
            gate.authorize(incline_write()),
            Err(GateClosed::AwaitingConfirmation)
        );
        // Either answer opens the gate; what is written then is the controller's to decide.
        assert_eq!(gate.confirm(false), Some(Proposal::default()));
        assert_eq!(
            gate.authorize(incline_write()).map(|w| w.request()),
            Ok(Request::SetTargetInclination(0))
        );
    }

    #[test]
    fn reduction_path_refuses_start() {
        let gate = reconnected_with_latched_stop();
        assert_eq!(
            gate.authorize_reduction(BeltWrite::Start, measured(900)),
            Err(ReductionRefused::Start)
        );
        assert_eq!(
            gate.authorize_reduction(BeltWrite::Start, measured(0)),
            Err(ReductionRefused::Start)
        );
    }

    #[test]
    fn reduction_path_refuses_when_the_measured_speed_is_unknown() {
        let gate = reconnected_with_latched_stop();
        assert_eq!(
            gate.authorize_reduction(speed_write(0), None),
            Err(ReductionRefused::SpeedUnknown)
        );
    }

    #[test]
    fn reduction_path_refuses_without_a_latched_stop() {
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(pursued(), None);
        gate.link_ready();
        assert_eq!(
            gate.authorize_reduction(speed_write(100), measured(900)),
            Err(ReductionRefused::NoStopLatched)
        );
        // And again after the latch was released.
        gate.latch_stop();
        gate.release_stop();
        assert!(!gate.stop_latched());
        assert_eq!(
            gate.authorize_reduction(speed_write(100), measured(900)),
            Err(ReductionRefused::NoStopLatched)
        );
    }

    #[test]
    fn reduction_path_refuses_while_the_link_is_down() {
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(pursued(), None);
        assert!(gate.latch_stop());
        assert_eq!(
            gate.authorize_reduction(speed_write(100), measured(900)),
            Err(ReductionRefused::LinkDown)
        );
    }

    #[test]
    fn stop_is_not_latched_before_the_first_link() {
        let mut gate = LinkGate::new();
        assert!(!gate.latch_stop());
        assert!(!gate.stop_latched());
        // The first link opens the gate with nothing waiting.
        assert_eq!(gate.link_ready(), GateState::Open);
        assert_eq!(
            gate.authorize_reduction(speed_write(100), measured(900)),
            Err(ReductionRefused::NoStopLatched)
        );
    }

    #[test]
    fn latched_stop_empties_the_proposal_and_takes_no_new_one() {
        let mut gate = LinkGate::new();
        gate.link_ready();
        gate.link_lost(pursued(), None);
        assert_eq!(gate.proposal(), pursued());
        gate.latch_stop();
        assert!(gate.proposal().is_empty());
        gate.propose_speed(Speed::from_centi_kmh(910));
        gate.propose_incline(Incline::from_deci_percent(25));
        assert!(gate.proposal().is_empty());
        gate.link_ready();
        // Confirming with "resume" has nothing to take up.
        assert_eq!(gate.confirm(true), Some(Proposal::default()));
    }

    #[test]
    fn latch_survives_link_flapping_until_it_is_released() {
        let mut gate = reconnected_with_latched_stop();
        for _ in 0..5 {
            gate.link_lost(pursued(), None);
            assert!(gate.stop_latched());
            assert!(gate.proposal().is_empty());
            assert_eq!(gate.link_ready(), GateState::AwaitingConfirmation);
        }
        assert!(
            gate.authorize_reduction(speed_write(100), measured(900))
                .is_ok()
        );
        gate.release_stop();
        assert!(!gate.stop_latched());
        // Rule 3 is back in full: the confirmation is still pending.
        assert_eq!(gate.state(), GateState::AwaitingConfirmation);
        assert_eq!(
            gate.authorize(speed_write(100)),
            Err(GateClosed::AwaitingConfirmation)
        );
    }

    #[test]
    fn latch_expires_after_exactly_the_expiry_time_of_waiting() {
        let mut gate = reconnected_with_latched_stop();
        gate.latch_elapsed(Duration::ZERO);
        gate.latch_elapsed(LATCHED_STOP_EXPIRY - Duration::from_millis(1));
        assert!(!gate.latch_expired(), "one millisecond short");
        gate.latch_elapsed(Duration::from_millis(1));
        assert!(gate.latch_expired());
        // Past it, without overflow.
        gate.latch_elapsed(Duration::MAX);
        assert!(gate.latch_expired());
        // Expiry is reported; releasing is the owner's step, and ends the exception.
        gate.release_stop();
        assert!(!gate.latch_expired());
        assert_eq!(
            gate.authorize_reduction(speed_write(100), measured(900)),
            Err(ReductionRefused::NoStopLatched)
        );
    }

    #[test]
    fn latch_clock_is_not_restarted_by_the_link_but_by_a_new_latch() {
        let mut gate = reconnected_with_latched_stop();
        gate.latch_elapsed(Duration::from_secs(40));
        // The link comes and goes: the clock runs on.
        gate.link_lost(pursued(), None);
        gate.link_ready();
        gate.link_lost(pursued(), None);
        gate.latch_elapsed(Duration::from_secs(19));
        assert!(!gate.latch_expired());
        // Stop asked for again: a fresh minute.
        gate.latch_stop();
        gate.latch_elapsed(Duration::from_secs(59));
        assert!(!gate.latch_expired());
        gate.latch_elapsed(Duration::from_secs(1));
        assert!(gate.latch_expired());
    }

    #[test]
    fn latch_clock_does_nothing_without_a_latch_and_duration_max_expires_it_at_once() {
        let mut gate = LinkGate::new();
        gate.latch_elapsed(Duration::MAX);
        assert!(!gate.latch_expired());
        let mut gate = reconnected_with_latched_stop();
        gate.latch_elapsed(Duration::MAX);
        assert!(gate.latch_expired());
    }

    #[test]
    fn safe_commands_map_to_their_requests() {
        assert_eq!(
            SafeCommand::RequestControl.request(),
            Request::RequestControl
        );
        assert_eq!(
            SafeCommand::Stop.request(),
            Request::StopOrPause(StopKind::Stop)
        );
        assert_eq!(
            SafeCommand::Pause.request(),
            Request::StopOrPause(StopKind::Pause)
        );
        assert_eq!(SafeCommand::Reset.request(), Request::Reset);
    }

    #[test]
    fn backoff_doubles_up_to_the_longest_delay_and_resets() {
        let mut backoff = ReconnectBackoff::default();
        let delays: Vec<u64> = (0..7).map(|_| backoff.next_delay().as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30]);
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
    }

    #[test]
    fn backoff_limits_do_not_overflow() {
        let mut backoff = ReconnectBackoff::new(Duration::MAX, Duration::MAX);
        assert_eq!(backoff.next_delay(), Duration::MAX);
        assert_eq!(backoff.next_delay(), Duration::MAX);
        let mut backoff = ReconnectBackoff::new(Duration::ZERO, Duration::from_secs(5));
        assert_eq!(backoff.next_delay(), Duration::ZERO);
        assert_eq!(backoff.next_delay(), Duration::ZERO);
        // First above longest: every delay is the longest.
        let mut backoff = ReconnectBackoff::new(Duration::from_secs(9), Duration::from_secs(5));
        assert_eq!(backoff.next_delay(), Duration::from_secs(5));
    }
}
