//! The ramp lead end to end: workout engine, belt controller and simulated treadmill on the
//! virtual clock.
//!
//! The bench below wires them the way the app does: the engine's desired speed goes to the
//! controller as a speed intent whenever it changes, a console speed change is passed to the
//! engine as an override, and a link loss cancels the lead.
//!
//! The simulated belt accelerates at 1.00 km/h per second, a made-up number: these tests show
//! that the pieces fit together, not how a real belt behaves.
#![expect(
    clippy::expect_used,
    reason = "a test should stop at the first unexpected error"
)]

use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_core::control::belt::{BeltController, ControlConfig, Effect, Input, Intent};
use fennecpace_core::control::follow::MachineChange;
use fennecpace_core::control::targets::RampRate;
use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::{Distance, Incline, Speed};
use fennecpace_core::workout::engine::{
    ConsoleChange, Engine, EngineConfig, Event as EngineEvent, RampLead, TickInput,
};
use fennecpace_core::workout::model::{Workout, WorkoutId};
use fennecpace_core::workout::quick::QuickEntry;
use fennecpace_core::workout::target::{PaceTable, TodayOffset};
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_ftms::session::{Action, Characteristic, Event, GattFailure};
use fennecpace_ftms::transport::{Transport, TransportError};
use fennecpace_sim::{SimConfig, SimLink, SimulatedTreadmill};

const TICK: Duration = Duration::from_millis(100);

/// The reference recovery and repeat: 6:35 /km is 9.1 km/h, 3:35 /km is 16.7 km/h.
const WORKOUT: &str = "1:00@6:35 + 0:40@3:35 + 1:00@6:35";
const RECOVERY: u16 = 910;
const REP: u16 = 1670;
/// Tick at which the repeat starts and ends.
const REP_START: u32 = 600;
const REP_END: u32 = 1000;

fn now<F: Future>(future: F) -> Option<F::Output> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

fn failure<T>(result: Option<Result<T, TransportError>>) -> Result<T, GattFailure> {
    match result {
        Some(result) => result.map_err(|error| GattFailure::from(&error)),
        None => Err(GattFailure::Other),
    }
}

struct Bench {
    sim: SimulatedTreadmill,
    link: Option<SimLink>,
    belt: BeltController,
    engine: Engine,
    /// The speed last handed to the controller for the workout.
    sent_speed: Option<Speed>,
    measured: Option<Speed>,
    distance: Option<Distance>,
    /// Ticks since the workout started.
    ticks: u32,
    /// Tick at which each step started, by step index.
    step_starts: Vec<(u64, u32)>,
    /// Every speed written to the control point since the workout started, with its tick.
    speed_writes: Vec<(u32, u16)>,
}

impl Bench {
    /// A bench with the belt settled at the recovery speed and the workout started.
    /// `lead` says whether the ramp lead is on, as the app's "Ramp lead" setting would.
    fn started(lead: bool, cap: u16) -> Self {
        let workout = Workout {
            id: WorkoutId::from_u128(1),
            name: String::new(),
            blocks: WORKOUT
                .parse::<QuickEntry>()
                .expect("valid shorthand")
                .blocks,
        };
        let engine = Engine::new(
            &workout,
            PaceTable::new(),
            EngineConfig::default(),
            TodayOffset::NONE,
        )
        .expect("workout has steps");
        let caps = UserCaps::new(Speed::from_centi_kmh(cap), Incline::ZERO);
        let sim = SimulatedTreadmill::new(SimConfig::full_control());
        let mut bench = Self {
            link: Some(sim.connect()),
            sim,
            belt: BeltController::new(ControlConfig::default(), caps),
            engine,
            sent_speed: None,
            measured: None,
            distance: None,
            ticks: 0,
            step_starts: Vec::new(),
            speed_writes: Vec::new(),
        };
        bench.feed(Input::Session(Event::LinkUp));
        // The rate of a fresh installation, set on the live controller.
        let rate = RampRate::DEFAULT;
        bench.feed(Input::Intent(Intent::SetRampRate(rate)));
        bench.sim.console_start();
        bench.pump();
        bench.feed(Input::Intent(Intent::SetSpeed(Speed::from_centi_kmh(
            RECOVERY.min(cap),
        ))));
        for _ in 0..150 {
            bench.advance();
        }
        assert_eq!(bench.sim.state().speed, RECOVERY.min(cap));
        // Only the writes of the workout are of interest.
        bench.speed_writes.clear();
        if lead {
            bench.engine.set_ramp_lead(Some(RampLead {
                speed_limit: bench.belt.speed_bounds().ok().map(|b| b.highest().speed()),
                ..RampLead::new(rate)
            }));
        }
        // The user confirmed the start (safety rule: confirm before a plan first changes the belt).
        let events = bench.engine.start().expect("ready");
        bench.note(&events);
        bench.push_targets();
        bench
    }

    fn feed(&mut self, input: Input<'_>) {
        for effect in self.belt.handle(input) {
            match effect {
                Effect::Gatt(action) => self.perform(&action),
                Effect::Data(data) => {
                    if let Some(speed) = data.instantaneous_speed {
                        self.measured = Some(Speed::from_centi_kmh(speed));
                    }
                    if let Some(distance) = data.total_distance {
                        self.distance = Some(Distance::from_metres(distance.get()));
                    }
                }
                // Safety rule: the machine wins, in the engine too.
                Effect::MachineChanged(MachineChange::Speed(_)) => {
                    let _ = self.engine.console_override(ConsoleChange::Speed);
                }
                Effect::LinkLost { .. } => self.engine.cancel_lead(),
                _ => {}
            }
        }
    }

    fn perform(&mut self, action: &Action) {
        match action {
            Action::Subscribe(characteristic) => {
                let result = match self.link.as_mut() {
                    Some(link) => failure(now(link.subscribe(characteristic.uuid()))),
                    None => Err(GattFailure::Disconnected),
                };
                self.feed(Input::Session(Event::Subscribed {
                    characteristic: *characteristic,
                    result,
                }));
            }
            Action::Read(characteristic) => {
                let result = match self.link.as_mut() {
                    Some(link) => failure(now(link.read(characteristic.uuid()))),
                    None => Err(GattFailure::Disconnected),
                };
                self.feed(Input::Session(Event::ReadDone {
                    characteristic: *characteristic,
                    result: result.as_deref().map_err(|error| *error),
                }));
            }
            Action::Write { id, value } => {
                if let Ok(Request::SetTargetSpeed(speed)) = Request::decode(value) {
                    self.speed_writes.push((self.ticks, speed));
                }
                let result = match self.link.as_mut() {
                    Some(link) => {
                        failure(now(link.write(Characteristic::ControlPoint.uuid(), value)))
                    }
                    None => Err(GattFailure::Disconnected),
                };
                self.feed(Input::Session(Event::Written { id: *id, result }));
                self.pump();
            }
        }
    }

    fn pump(&mut self) {
        loop {
            let next = match self.link.as_mut() {
                Some(link) => now(link.next_notification()),
                None => return,
            };
            match next {
                None => return,
                Some(Err(_)) => {
                    self.link = None;
                    self.feed(Input::Session(Event::LinkDown));
                    return;
                }
                Some(Ok(notification)) => {
                    let characteristic = Characteristic::from_uuid(notification.characteristic)
                        .expect("known characteristic");
                    self.feed(Input::Session(Event::Notification {
                        characteristic,
                        value: &notification.value,
                    }));
                }
            }
        }
    }

    /// Moves the machine and the controller by one tick, without the workout.
    fn advance(&mut self) {
        self.sim.advance(TICK);
        self.pump();
        self.feed(Input::Session(Event::Elapsed(TICK)));
    }

    /// One tick of everything.
    fn tick(&mut self) {
        self.ticks += 1;
        self.advance();
        let events = self.engine.tick(TickInput {
            elapsed: TICK,
            total_distance: self.distance,
            speed: self.measured,
        });
        self.note(&events);
        self.push_targets();
    }

    fn run_to(&mut self, tick: u32) {
        while self.ticks < tick {
            self.tick();
        }
    }

    fn note(&mut self, events: &[EngineEvent]) {
        for event in events {
            if let EngineEvent::StepStarted(info) = event {
                self.step_starts.push((info.index, self.ticks));
            }
        }
    }

    /// Hands the engine's desired speed to the controller when it changes.
    fn push_targets(&mut self) {
        match self.engine.desired().speed {
            Some(speed) if self.sent_speed != Some(speed) => {
                self.sent_speed = Some(speed);
                self.feed(Input::Intent(Intent::SetSpeed(speed)));
            }
            Some(_) => {}
            None => self.sent_speed = None,
        }
    }

    fn belt_speed(&self) -> u16 {
        self.sim.state().speed
    }

    /// Runs until the belt is at `speed` and returns the tick, at most to tick `limit`.
    fn tick_reaching(&mut self, speed: u16, limit: u32) -> Option<u32> {
        while self.ticks < limit {
            if self.belt_speed() == speed {
                return Some(self.ticks);
            }
            self.tick();
        }
        None
    }
}

#[test]
fn with_the_lead_the_belt_is_at_pace_when_the_repeat_starts() {
    let mut bench = Bench::started(true, 1800);
    // 7.60 km/h at 1.00 km/h per second plus the 0.2 s settle time: 7.8 s before the repeat.
    bench.run_to(REP_START - 79);
    assert_eq!(bench.speed_writes, Vec::<(u32, u16)>::new());
    assert_eq!(bench.belt_speed(), RECOVERY);

    let reached = bench
        .tick_reaching(REP, REP_END)
        .expect("belt reaches the pace");
    assert!(
        reached.abs_diff(REP_START) <= 1,
        "belt at pace at tick {reached}, repeat starts at tick {REP_START}"
    );
    bench.run_to(REP_START);
    assert_eq!(bench.step_starts, vec![(0, 0), (1, REP_START)]);
    // Rule 6 holds for the led ramp: one step of the ramp rate per second, never a jump.
    let speeds: Vec<u16> = bench.speed_writes.iter().map(|(_, speed)| *speed).collect();
    assert_eq!(speeds, vec![1010, 1110, 1210, 1310, 1410, 1510, 1610, 1670]);
    assert!(
        bench
            .speed_writes
            .windows(2)
            .all(|pair| pair[1].0 - pair[0].0 >= 10)
    );
}

#[test]
fn without_the_lead_the_belt_starts_accelerating_when_the_repeat_starts() {
    let mut bench = Bench::started(false, 1800);
    bench.run_to(REP_START - 1);
    assert_eq!(bench.speed_writes, Vec::<(u32, u16)>::new());
    bench.run_to(REP_START);
    assert_eq!(bench.belt_speed(), RECOVERY);
    let reached = bench
        .tick_reaching(REP, REP_END)
        .expect("belt reaches the pace");
    // Late by the whole ramp: 7.8 s of a 40 s repeat.
    assert_eq!(reached, REP_START + 78);
}

#[test]
fn the_repeat_runs_at_full_pace_to_its_end_and_only_then_slows_down() {
    let mut bench = Bench::started(true, 1800);
    bench.run_to(REP_END - 1);
    assert_eq!(bench.belt_speed(), REP);
    assert_eq!(bench.sim.state().target_speed, REP);
    let before = bench.speed_writes.len();
    bench.run_to(REP_END + 3);
    // The first lower target is written after the repeat ended, one ramp step down.
    assert_eq!(bench.speed_writes.get(before), Some(&(REP_END + 2, 1570)));
    assert!(bench.belt_speed() < REP);
}

#[test]
fn led_target_is_clamped_to_the_user_cap_like_any_other() {
    // Cap 12.0 km/h, below the 16.7 km/h repeat.
    let mut bench = Bench::started(true, 1200);
    let reached = bench
        .tick_reaching(1200, REP_END)
        .expect("belt reaches the cap");
    // The lead is sized for the rise to the cap (2.90 km/h: 3.1 s), so the belt is at the cap
    // when the repeat starts, not long before.
    assert!(
        reached.abs_diff(REP_START) <= 1,
        "belt at the cap at tick {reached}"
    );
    bench.run_to(REP_END - 1);
    assert_eq!(bench.belt_speed(), 1200);
    assert!(bench.speed_writes.iter().all(|(_, speed)| *speed <= 1200));
    assert_eq!(
        bench.speed_writes.last().map(|(_, speed)| *speed),
        Some(1200)
    );
}

#[test]
fn console_speed_change_during_the_lead_ends_it_and_the_app_does_not_fight() {
    let mut bench = Bench::started(true, 1800);
    bench.run_to(REP_START - 40);
    assert!(!bench.speed_writes.is_empty());
    // The user slows the belt on the console while the app is speeding it up.
    bench.sim.console_set_speed(800);
    bench.pump();
    let before = bench.speed_writes.len();
    bench.run_to(REP_START - 1);
    // The machine wins: nothing more is written for this boundary.
    assert_eq!(bench.speed_writes.len(), before);
    assert_eq!(bench.sim.state().target_speed, 800);
    assert_eq!(bench.engine.snapshot().lead_speed, None);
    // The repeat then starts on time and ramps from its start, as without the lead.
    bench.run_to(REP_START + 10);
    assert_eq!(
        bench.speed_writes.get(before).map(|(_, speed)| *speed),
        Some(900)
    );
}

#[test]
fn link_loss_during_the_lead_ends_it_and_nothing_is_written_before_the_confirmation() {
    let mut bench = Bench::started(true, 1800);
    bench.run_to(REP_START - 40);
    bench.sim.drop_link();
    bench.pump();
    assert_eq!(bench.engine.snapshot().lead_speed, None);
    // Somebody sets another speed at the machine meanwhile, so the run does not simply carry on.
    bench.sim.console_set_speed(300);
    bench.sim.advance(Duration::from_secs(10));
    // Back on the link: no target is written until the user confirms, lead or no lead.
    bench.link = Some(bench.sim.connect());
    bench.feed(Input::Session(Event::LinkUp));
    let before = bench.speed_writes.len();
    bench.run_to(REP_START + 100);
    assert_eq!(bench.speed_writes.len(), before);
}
