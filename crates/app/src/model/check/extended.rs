//! The steps of the control test: which it takes, when each is over and what it teaches.
//!
//! The one way out is an [`Ask`] to the model. A step that does not work is recorded and the
//! test goes on with the next one, and a step counts as reached only by the speed or incline the machine reports. A command
//! that was accepted and changed nothing is recorded as just that.
//!
//! The order is chosen so that each step can rely on the ones before it. The spacing comes before
//! the speed points, because a ramp to them sends a command every second and would fail on a
//! machine that drops them for another reason than the one under test. The Stop is checked before
//! the reset, because a reset is sent to a standing belt only.

use std::time::Duration;

use fennecpace_ftms::codec::control_point::OpCode;

use super::super::steering::{Habits, PROBE_STEP, StartWay};
use super::{
    ACCEPT_BUDGET, ACCEPT_DELAY, Ask, Belt, INCLINE_SETTLE, INCLINE_STEP, INCLINE_TOLERANCE, Kind,
    Move, Plan, SPEED_SETTLE, SPEED_STEP, SPEED_TOLERANCE, START_BUDGET, Script, bump,
};

/// How long one try to start the belt may take. Longer than a machine's countdown.
pub const TRY_BUDGET: Duration = Duration::from_secs(12);

/// How long the user may think about "Try anyway".
pub const QUESTION_BUDGET: Duration = Duration::from_secs(120);

/// Longest wait for the belt to stand after a Stop between two steps.
pub const HALT_BUDGET: Duration = Duration::from_secs(30);

/// Longest wait for the belt to stand after a Pause, or to move after a Resume.
pub const PAUSE_BUDGET: Duration = Duration::from_secs(20);

/// Longest wait for an answer that nothing measured confirms (control, reset).
const ANSWER_BUDGET: Duration = Duration::from_secs(20);

/// An answer that came back as an error ends a step no earlier than this after it began.
const SHORT_WAIT: Duration = Duration::from_secs(1);

/// After the settle time a value still counts, as late, for this much longer.
const SPEED_LATE: Duration = Duration::from_secs(10);
const INCLINE_LATE: Duration = Duration::from_secs(40);

/// The pace of the test until it knows what the machine can take.
const CAREFUL_SPACING_MS: u16 = 2000;

/// Tried if not even the careful pace works.
const SLOWEST_SPACING_MS: u16 = 3000;

/// The paces tried, slowest first.
const SPACINGS_MS: [u16; 4] = [CAREFUL_SPACING_MS, 1000, 500, 250];

/// How many small changes are sent at each pace.
const BURST: i32 = 4;

/// After this many points in a row that were not reached, the rest of the axis is left out.
const MISSES: u8 = 2;

/// The largest change of the incline between two points of the test, 0.1 %.
const INCLINE_SPAN: i32 = 50;

/// How a step that was not taken is explained, or what it asks for.
pub(super) type Begun = Result<Option<Ask>, String>;

/// The steps of the test. `console`: control was refused with the belt standing, so the
/// user starts it.
pub(super) fn moves(plan: &Plan, belt: &Belt, console: bool) -> Vec<Move> {
    let mut moves = Vec::new();
    if console {
        if !belt.running {
            moves.push(Move::ConsoleStart);
        }
        moves.push(Move::Control);
        moves.push(Move::LeftOut(
            "start_alone",
            "Control is given only while the belt runs.",
        ));
    } else {
        if belt.running {
            moves.push(Move::Halt);
        }
        moves.push(Move::StartTry(StartWay::Start));
    }
    match plan.speed {
        Some(_) => {
            moves.extend(SPACINGS_MS.map(Move::Spacing));
            moves.extend(speed_points(plan).into_iter().map(Move::SpeedPoint));
        }
        None => moves.push(Move::LeftOut(
            "speed_point",
            "This treadmill takes no speed targets.",
        )),
    }
    match plan.incline {
        Some(_) => moves.extend(
            incline_points(plan, belt)
                .into_iter()
                .map(Move::InclinePoint),
        ),
        None => moves.push(Move::LeftOut(
            "incline_point",
            "This treadmill takes no incline targets.",
        )),
    }
    moves.extend([
        Move::Pause,
        Move::Resume,
        Move::StopBelt,
        Move::Reset,
        Move::ControlAgain,
        Move::Finish,
    ]);
    moves
}

/// A quarter, half and three quarters of the way through what may be written, and back to the
/// lowest. All inside the machine's range and the user's limit.
pub(super) fn speed_points(plan: &Plan) -> Vec<i32> {
    let Some(b) = plan.speed else {
        return Vec::new();
    };
    let step = b.step.max(1);
    let mut points: Vec<i32> = (1..=3)
        .map(|quarter| b.low + (b.high - b.low) * quarter / 4)
        .map(|point| b.low + (point - b.low) / step * step)
        .filter(|point| *point > b.low)
        .collect();
    points.dedup();
    if !points.is_empty() {
        points.push(b.low);
    }
    points
}

/// One small step, a larger one, and back to where the deck was.
pub(super) fn incline_points(plan: &Plan, belt: &Belt) -> Vec<i32> {
    let Some(b) = plan.incline else {
        return Vec::new();
    };
    let base = belt
        .target_incline
        .or(belt.incline)
        .unwrap_or(b.low)
        .clamp(b.low, b.high);
    let step = b.step.max(1);
    // On the machine's grid, also if the deck stands between two steps.
    let base = b.low + (base - b.low) / step * step;
    let (small, large) = (bump(INCLINE_STEP, step), bump(INCLINE_SPAN, step));
    let sign = if base + small <= b.high { 1 } else { -1 };
    let room = if sign > 0 {
        b.high - base
    } else {
        base - b.low
    };
    let large = large.min(room / step * step);
    if small > room {
        return Vec::new();
    }
    let mut points = vec![base + sign * small];
    if large > small {
        points.push(base + sign * large);
    }
    points.push(base);
    points
}

/// The habits the test begins with: nothing assumed, at a careful pace.
pub(super) const fn first_habits() -> Habits {
    Habits {
        start: StartWay::Start,
        pause: true,
        spacing: Duration::from_millis(CAREFUL_SPACING_MS as u64),
        despite_refusal: false,
    }
}

const fn next_way(way: StartWay) -> Option<StartWay> {
    match way {
        StartWay::Unknown | StartWay::Start => Some(StartWay::StartThenSpeed),
        StartWay::StartThenSpeed => Some(StartWay::Speed),
        StartWay::Speed => Some(StartWay::SpeedThenStart),
        StartWay::SpeedThenStart => None,
    }
}

impl Script {
    /// Puts `moves` in front of what is still to come after the step in progress.
    fn insert(&mut self, moves: Vec<Move>) {
        let at = (self.at + 1).min(self.actions.len());
        self.actions.splice(at..at, moves);
    }

    /// Leaves out the coming steps that `drop` picks.
    fn leave_out(&mut self, drop: impl Fn(&Move) -> bool) {
        let mut index = 0;
        let at = self.at;
        self.actions.retain(|action| {
            let keep = index <= at || !drop(action);
            index += 1;
            keep
        });
    }

    /// Whether the machine's answer to the command of this step was an error.
    fn refused(&self) -> Option<&'static str> {
        self.current
            .as_ref()
            .and_then(|c| c.response)
            .filter(|response| *response != "accepted")
    }

    /// The answer to this step's command, as far as one came.
    fn answered(&self, op: OpCode) -> Option<&'static str> {
        let op = u8::from(op);
        self.current
            .as_ref()
            .and_then(|c| c.answer)
            .filter(|(answered, _)| *answered == op)
            .map(|(_, result)| result)
    }

    fn next(&mut self) {
        self.at += 1;
    }

    /// Closes the step in progress with what the belt did, and goes on.
    fn conclude(
        &mut self,
        response: &'static str,
        outcome: &'static str,
        note: Option<&str>,
    ) -> Option<Ask> {
        if let Some(current) = &mut self.current {
            current.outcome = Some(outcome);
        }
        let reached = matches!(outcome, "reached" | "late");
        self.close(response, Some(reached), note.map(str::to_owned));
        self.next();
        None
    }

    /// Begins a step. `Err`: it is left out,
    /// and why.
    pub(super) fn begin_more(&mut self, action: Move, belt: &Belt) -> Begun {
        match action {
            Move::LeftOut(_, why) => Err(why.to_owned()),
            Move::ConsoleStart | Move::Finish => Ok(None),
            Move::Control | Move::ControlAgain => {
                let wanted = !belt.granted && !belt.asking_control;
                Ok(wanted.then_some(Ask::Control))
            }
            Move::StartTry(way) => {
                self.habits = Some(Habits {
                    start: way,
                    ..self.habits.unwrap_or(first_habits())
                });
                Ok(Some(Ask::Start))
            }
            Move::Halt | Move::StopBelt => {
                self.machine_stopped = false;
                self.stop_on_console = false;
                Ok(Some(Ask::Halt))
            }
            Move::TryAnyway => {
                let (Some(bounds), Some(now)) = (self.plan.speed, belt.speed) else {
                    return Err("The treadmill reports no speed.".to_owned());
                };
                // One write: no more than one step of the ramp.
                let change = bump(SPEED_STEP.min(belt.ramp_step.max(1)), bounds.step);
                let goal = if now + change <= bounds.high {
                    now + change
                } else {
                    now - change
                };
                if goal < bounds.low || goal > bounds.high {
                    return Err("No room for a small change inside your limit.".to_owned());
                }
                self.ask_for(goal);
                Ok(Some(Ask::Speed(goal)))
            }
            Move::Spacing(ms) => {
                let bounds = self.plan.speed.ok_or("No speed targets.")?;
                // A belt that has just started may still be below the lowest speed.
                let now = belt
                    .target_speed
                    .or(belt.speed)
                    .unwrap_or(bounds.low)
                    .clamp(bounds.low, bounds.high);
                let change = BURST * bump(i32::from(PROBE_STEP), bounds.step);
                let goal = if now + change <= bounds.high {
                    now + change
                } else {
                    now - change
                };
                if goal < bounds.low {
                    self.leave_out(|action| matches!(action, Move::Spacing(_)));
                    return Err("No room for four small changes inside your limit.".to_owned());
                }
                self.habits = Some(Habits {
                    spacing: Duration::from_millis(u64::from(ms)),
                    ..self.habits.unwrap_or(first_habits())
                });
                if let Some(current) = &mut self.current {
                    current.goal = Some(goal);
                }
                Ok(Some(Ask::Pace { ms, goal }))
            }
            Move::SpeedPoint(goal) => {
                self.ask_for(goal);
                Ok(Some(Ask::Speed(goal)))
            }
            Move::InclinePoint(goal) => {
                self.ask_for(goal);
                Ok(Some(Ask::Incline(goal)))
            }
            Move::Pause => Ok(Some(Ask::Pause)),
            Move::Resume => Ok(Some(Ask::Start)),
            Move::Reset => {
                if !belt.granted {
                    Err("The app holds no control.".to_owned())
                } else if belt.standing {
                    Ok(Some(Ask::Reset))
                } else {
                    Err("The belt is not known to stand.".to_owned())
                }
            }
            // The last Stop begins in `Script::begin`.
            Move::Stop => Ok(None),
        }
    }

    fn ask_for(&mut self, goal: i32) {
        if let Some(current) = &mut self.current {
            current.asked = Some(goal);
            current.goal = Some(goal);
        }
    }

    /// Looks at the step in progress.
    pub(super) fn progress_more(&mut self, action: Move, belt: &Belt) -> Option<Ask> {
        let began = self.current.as_ref()?.began;
        let age = self.clock.saturating_sub(began);
        match action {
            Move::ConsoleStart => {
                if belt.running {
                    self.close("console", Some(true), None);
                    self.next();
                    return None;
                }
                if age >= START_BUDGET {
                    return self.fail("timeout", "timeout", "The belt did not start.".to_owned());
                }
                None
            }
            Move::Control => self.control(belt, age),
            Move::ControlAgain => {
                if belt.granted {
                    self.close("accepted", None, None);
                    self.next();
                } else if (age >= SHORT_WAIT && !belt.asking_control) || age >= ANSWER_BUDGET {
                    let answer = self
                        .answered(OpCode::RequestControl)
                        .or(self.refused())
                        .unwrap_or("timeout");
                    self.close(answer, None, None);
                    self.next();
                }
                None
            }
            Move::StartTry(way) => self.start_try(way, belt, age),
            Move::Halt => self.halt(belt, age),
            Move::StopBelt => self.stop_belt(belt, age),
            Move::TryAnyway => {
                let (response, outcome) = self.follow(belt, age)?;
                let obeyed = matches!(outcome, "reached" | "late");
                self.findings.obeys_despite_refusal = Some(obeyed);
                // Over with the one change, whatever came of it.
                self.habits = Some(first_habits());
                let _none = self.conclude(response, outcome, None);
                self.end("no_control")
            }
            Move::Spacing(ms) => self.spacing(ms, belt, age),
            Move::SpeedPoint(_) | Move::InclinePoint(_) => {
                if matches!(action, Move::SpeedPoint(_)) && !belt.running {
                    return self.fail(
                        "step_failed",
                        "not_sent",
                        "The belt stopped during the test.".to_owned(),
                    );
                }
                let (response, outcome) = self.follow(belt, age)?;
                let reached = matches!(outcome, "reached" | "late");
                self.misses = if reached { 0 } else { self.misses + 1 };
                let _none = self.conclude(response, outcome, None);
                self.give_up_axis(action.kind());
                None
            }
            Move::Pause => self.pause(belt, age),
            Move::Resume => {
                if belt.running {
                    return self.conclude("accepted", "reached", None);
                }
                if (self.refused().is_some() && age >= SHORT_WAIT * 2) || age >= PAUSE_BUDGET {
                    // The Pause itself stopped the belt and stays in use: without it the Pause
                    // button of a run would leave the belt moving.
                    let response = self.start_answer();
                    return self.conclude(
                        response,
                        "no_change",
                        Some("The belt did not move again after the pause."),
                    );
                }
                None
            }
            Move::Reset => {
                let answer = self.answered(OpCode::Reset).or(self.refused());
                let response = match answer {
                    Some(answer) if age >= SHORT_WAIT => answer,
                    None if age >= ANSWER_BUDGET => "timeout",
                    _ => return None,
                };
                self.close(response, None, None);
                if response != "accepted" {
                    self.leave_out(|action| *action == Move::ControlAgain);
                }
                self.next();
                None
            }
            Move::Finish => {
                // The belt was seen standing. Unless somebody has started it since, there is
                // nothing left to stop and the run is closed.
                self.current = None;
                if belt.standing {
                    self.finishing = true;
                    Some(Ask::Finish)
                } else {
                    if let Some(last) = self.actions.get_mut(self.at) {
                        *last = Move::Stop;
                    }
                    None
                }
            }
            Move::LeftOut(..) | Move::Stop => None,
        }
    }

    /// Control with the belt running: the answer that counts after a refusal on a standing belt.
    fn control(&mut self, belt: &Belt, age: Duration) -> Option<Ask> {
        if belt.granted {
            // The step is there only after a refusal on the standing belt.
            self.findings.needs_running_belt = Some(true);
            self.close("accepted", None, None);
            self.next();
            return None;
        }
        if (age < SHORT_WAIT || belt.asking_control) && age < ANSWER_BUDGET {
            return None;
        }
        let answer = self
            .answered(OpCode::RequestControl)
            .filter(|answer| *answer != "accepted")
            .unwrap_or("control_not_permitted");
        let note = "The treadmill refuses control with the belt running, too.".to_owned();
        if self.plan.speed.is_none() {
            return self.fail("no_control", answer, note);
        }
        self.close(answer, None, Some(note));
        self.next();
        // Nothing but the question and, if the user wants it, one small change.
        self.actions.truncate(self.at);
        self.actions.extend([Move::TryAnyway, Move::Stop]);
        self.question_since = Some(self.clock);
        None
    }

    /// The user's answer to "Try anyway", or `false` when the time for it is over.
    pub(super) fn answer(&mut self, yes: bool) -> Option<Ask> {
        self.question_since.take()?;
        if yes {
            self.habits = Some(Habits {
                despite_refusal: true,
                ..self.habits.unwrap_or(first_habits())
            });
            return None;
        }
        self.open(Move::TryAnyway, None);
        self.close("skipped", None, Some("You chose not to try it.".to_owned()));
        self.next();
        self.end("no_control")
    }

    /// Ends the test early between two steps: what is left is the Stop.
    fn end(&mut self, reason: &'static str) -> Option<Ask> {
        self.fail(reason, "interrupted", String::new())
    }

    fn start_answer(&self) -> &'static str {
        self.refused()
            .or(self.answered(OpCode::StartOrResume))
            .or(self.answered(OpCode::SetTargetSpeed))
            .unwrap_or("timeout")
    }

    fn start_try(&mut self, way: StartWay, belt: &Belt, age: Duration) -> Option<Ask> {
        if belt.running {
            self.findings.start = Some(way);
            self.findings.needs_running_belt = Some(false);
            return self.conclude("accepted", "reached", None);
        }
        // A refusal is final for this sequence; an accepted one gets the time of a countdown.
        let over = (self.refused().is_some() && age >= SHORT_WAIT * 2) || age >= TRY_BUDGET;
        if !over {
            return None;
        }
        let then = match next_way(way).filter(|_| self.plan.speed.is_some()) {
            Some(next) => Move::StartTry(next),
            // None of them: the user starts the belt.
            None => Move::ConsoleStart,
        };
        self.insert(vec![Move::Halt, then]);
        let response = self.start_answer();
        self.conclude(response, "no_change", Some("The belt did not move."))
    }

    /// Whether the belt stands after a Stop, as far as the machine says.
    fn stands(&self, belt: &Belt, age: Duration) -> bool {
        // Some machines send no data once the belt is stopped: their answer has to do.
        age >= SHORT_WAIT
            && !belt.stopping
            && (belt.standing || (self.machine_stopped && age >= SPEED_SETTLE * 2))
    }

    fn halt(&mut self, belt: &Belt, age: Duration) -> Option<Ask> {
        if self.stands(belt, age) {
            // A machine that stands already may refuse the Stop. Standing is what counts.
            // It says nothing about a Stop with the belt running either.
            self.stop_on_console = false;
            let response = if self.machine_stopped {
                "accepted"
            } else {
                self.refused().unwrap_or("accepted")
            };
            return self.conclude(response, "reached", None);
        }
        if age >= HALT_BUDGET {
            return self.fail(
                "step_failed",
                "timeout",
                "The belt did not stop.".to_owned(),
            );
        }
        None
    }

    fn stop_belt(&mut self, belt: &Belt, age: Duration) -> Option<Ask> {
        // The machine took no Stop from the app. That it reports the belt stopped now is the
        // user's doing.
        let by_hand = self.stop_on_console;
        if self.stands(belt, age) {
            let response = if by_hand { "console" } else { "accepted" };
            return self.conclude(response, "reached", None);
        }
        let budget = if by_hand { START_BUDGET } else { HALT_BUDGET };
        if age >= budget {
            let response = if by_hand {
                "console"
            } else {
                self.refused()
                    .or(self.answered(OpCode::StopOrPause))
                    .unwrap_or("timeout")
            };
            if let Some(current) = &mut self.current {
                current.outcome = Some("no_change");
            }
            return self.fail(
                "step_failed",
                response,
                "The belt still moves. Stop it on the console.".to_owned(),
            );
        }
        None
    }

    fn pause(&mut self, belt: &Belt, age: Duration) -> Option<Ask> {
        if belt.standing && belt.speed == Some(0) {
            self.findings.pause = Some(true);
            return self.conclude("accepted", "reached", None);
        }
        let refused = self.refused();
        if refused.is_none() && age < PAUSE_BUDGET {
            return None;
        }
        let (response, outcome, note) = match refused {
            Some(answer) => (answer, "refused", None),
            None => (
                self.answered(OpCode::StopOrPause).unwrap_or("timeout"),
                "no_change",
                Some("The belt did not stop for the pause."),
            ),
        };
        self.findings.pause = Some(false);
        self.leave_out(|action| *action == Move::Resume);
        self.insert(vec![Move::LeftOut("resume", "The pause did not work.")]);
        self.conclude(response, outcome, note)
    }

    fn spacing(&mut self, ms: u16, belt: &Belt, age: Duration) -> Option<Ask> {
        let sent = |script: &Self| {
            script
                .current
                .as_ref()
                .is_some_and(|c| c.exchange.iter().any(|e| e.from == "app"))
        };
        if self.refused() == Some("not_sent") && !sent(self) {
            // Faster than the user's ramp: the app would never send at this pace either.
            let note = self.current.as_ref().and_then(|c| c.note.clone());
            self.close("skipped", None, note);
            self.leave_out(|action| matches!(action, Move::Spacing(_)));
            self.next();
            self.pace_found();
            return None;
        }
        let (response, outcome) = self.follow(belt, age)?;
        let all_accepted = self.current.as_ref().is_some_and(|c| {
            c.exchange
                .iter()
                .all(|e| e.result.is_none_or(|result| result == "accepted"))
        });
        let followed = matches!(outcome, "reached" | "late") && all_accepted;
        if followed {
            self.findings.spacing_ms = Some(ms);
        } else if ms == CAREFUL_SPACING_MS {
            self.leave_out(|action| matches!(action, Move::Spacing(_)));
            self.insert(vec![Move::Spacing(SLOWEST_SPACING_MS)]);
        } else {
            self.leave_out(|action| matches!(action, Move::Spacing(_)));
        }
        let note = (!followed).then_some("Not every command at this pace worked.");
        let outcome = if all_accepted { outcome } else { "refused" };
        let _none = self.conclude(response, outcome, note);
        self.pace_found();
        None
    }

    /// The rest of the test keeps to the shortest pace that worked so far.
    fn pace_found(&mut self) {
        let ms = self.findings.spacing_ms.unwrap_or(SLOWEST_SPACING_MS);
        self.habits = Some(Habits {
            spacing: Duration::from_millis(u64::from(ms)),
            ..self.habits.unwrap_or(first_habits())
        });
    }

    /// Too many points of this axis in a row were not reached: leaves out the rest, but goes back
    /// to where the axis came from.
    fn give_up_axis(&mut self, kind: Kind) {
        if self.misses < MISSES {
            return;
        }
        self.misses = 0;
        let of_axis = |action: &Move| {
            matches!(action, Move::SpeedPoint(_) | Move::InclinePoint(_)) && action.kind() == kind
        };
        let before = self.actions.len();
        let last = self.actions.iter().rposition(of_axis);
        let mut index = 0;
        let at = self.at;
        self.actions.retain(|action| {
            let keep = index < at || Some(index) == last || !of_axis(action);
            index += 1;
            keep
        });
        if self.actions.len() != before {
            let name = if kind == Kind::Speed {
                "speed_point"
            } else {
                "incline_point"
            };
            let at = self.at.min(self.actions.len());
            self.actions.insert(
                at,
                Move::LeftOut(name, "Two points in a row were not reached."),
            );
        }
    }

    /// Follows a speed or an incline until it is decided what became of it: the answer, and what
    /// the machine measured. `None`: not decided yet.
    fn follow(&mut self, belt: &Belt, age: Duration) -> Option<(&'static str, &'static str)> {
        let current = self.current.as_ref()?;
        let goal = current.sent.or(current.goal)?;
        let speed = current.action.kind() != Kind::Incline;
        let from = current.from;
        let (target, pending, measured, widest, settle, late) = if speed {
            (
                belt.target_speed,
                belt.speed_pending,
                belt.speed,
                SPEED_TOLERANCE,
                SPEED_SETTLE,
                SPEED_LATE,
            )
        } else {
            (
                belt.target_incline,
                belt.incline_pending,
                belt.incline,
                INCLINE_TOLERANCE,
                INCLINE_SETTLE,
                INCLINE_LATE,
            )
        };
        // Less than half of the change: staying where it was is never "there".
        let change = from.map_or(i32::MAX, |from| (goal - from).abs());
        let tolerance = widest.min((change - 1) / 2).max(1);
        let near = measured.is_some_and(|m| (m - goal).abs() <= tolerance);
        let stays = match (measured, from) {
            (Some(now), Some(from)) => (now - from).abs() <= tolerance,
            _ => true,
        };
        let elsewhere = if stays { "no_change" } else { "held" };
        if let Some(refused) = current.response.filter(|r| *r != "accepted") {
            return (age >= SHORT_WAIT).then_some((refused, "refused"));
        }
        let Some(accepted_at) = current.accepted_at else {
            if age >= ACCEPT_DELAY && current.sent.is_some() && target == current.sent && !pending {
                let now = self.clock;
                if let Some(current) = &mut self.current {
                    current.accepted_at = Some(now);
                    current.response = Some("accepted");
                }
            } else if age >= self.ramp_budget(belt, change) {
                return Some(("timeout", elsewhere));
            }
            return None;
        };
        let since = self.clock.saturating_sub(accepted_at);
        if near {
            let outcome = if since <= settle { "reached" } else { "late" };
            return Some(("accepted", outcome));
        }
        (since >= settle + late).then_some(("accepted", elsewhere))
    }

    /// How long the ramp over `change` may take until its last command is accepted.
    fn ramp_budget(&self, belt: &Belt, change: i32) -> Duration {
        let current = self.current.as_ref();
        if current.is_some_and(|c| c.action.kind() == Kind::Incline) {
            return ACCEPT_BUDGET;
        }
        let spacing = self.habits.map_or(Duration::ZERO, |habits| habits.spacing);
        let (step, pause) = match current.map(|c| c.action) {
            Some(Move::Spacing(_)) => (
                bump(
                    i32::from(PROBE_STEP),
                    self.plan.speed.map_or(1, |bounds| bounds.step),
                ),
                spacing,
            ),
            _ => (belt.ramp_step, spacing.max(Duration::from_secs(1))),
        };
        let change = if change == i32::MAX { 0 } else { change };
        let writes = u32::try_from(change / step.max(1) + 1).unwrap_or(1);
        // Half as long again, for answers that take their time.
        ACCEPT_BUDGET + pause.saturating_mul(writes).saturating_mul(3) / 2
    }
}

#[cfg(test)]
mod tests {
    use super::super::Bounds;
    use super::*;

    #[test]
    fn a_pause_that_stops_the_belt_stays_in_use_if_the_resume_fails() {
        let mut script = Script::new(Plan::default(), &Belt::default(), false);
        script.actions = vec![Move::Pause, Move::Resume, Move::Finish];
        let running = Belt {
            link_ok: true,
            run_open: true,
            in_control: true,
            granted: true,
            running: true,
            speed: Some(100),
            ..Belt::default()
        };
        let standing = Belt {
            running: false,
            standing: true,
            speed: Some(0),
            ..running
        };
        assert_eq!(script.poll(&running), Some(Ask::Pause));
        script.clock += SHORT_WAIT;
        let _ended = script.poll(&standing);
        if script.current.is_none() {
            assert_eq!(script.poll(&standing), Some(Ask::Start));
        }
        script.clock += PAUSE_BUDGET;
        let _ended = script.poll(&standing);
        let resume = script.steps.iter().find(|s| s.action == "resume");
        assert_eq!(resume.and_then(|s| s.reached), Some(false));
        assert_eq!(script.findings.pause, Some(true));
        assert!(script.findings.habits().pause);
    }

    #[test]
    fn small_changes_are_tried_from_a_belt_that_is_still_below_its_lowest_speed() {
        let goal = |low, high, speed| {
            let plan = Plan {
                speed: Some(Bounds {
                    low,
                    high,
                    step: 10,
                }),
                incline: None,
            };
            let mut script = Script::new(plan, &Belt::default(), false);
            let belt = Belt {
                speed: Some(speed),
                ..Belt::default()
            };
            script.begin_more(Move::Spacing(CAREFUL_SPACING_MS), &belt)
        };
        let pace = |goal| {
            Ok(Some(Ask::Pace {
                ms: CAREFUL_SPACING_MS,
                goal,
            }))
        };
        assert_eq!(goal(100, 2000, 30), pace(140));
        assert_eq!(goal(100, 2000, 100), pace(140));
        assert_eq!(goal(100, 2000, 2000), pace(1960));
        // Exactly enough room, and one step less.
        assert_eq!(goal(100, 140, 30), pace(140));
        assert!(goal(100, 130, 30).is_err());
    }
}
