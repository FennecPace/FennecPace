#![expect(clippy::expect_used, reason = "test setup with known-good input")]

use std::num::NonZeroU16;

use super::*;
use crate::control::targets::RampRate;
use crate::units::Pace;
use crate::workout::model::{Block, PaceId, Repeat, WorkoutId};
use crate::workout::quick::QuickEntry;
use crate::workout::target::ResolveError;
use crate::workout::templates;

const SEC: Duration = Duration::from_secs(1);

fn workout(text: &str) -> Workout {
    Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: text.parse::<QuickEntry>().expect("valid shorthand").blocks,
    }
}

fn engine_for(w: &Workout) -> Engine {
    Engine::new(
        w,
        PaceTable::new(),
        EngineConfig::default(),
        TodayOffset::NONE,
    )
    .expect("workout has steps")
}

fn started(text: &str) -> Engine {
    let mut e = engine_for(&workout(text));
    e.start().expect("ready");
    e
}

fn tick(e: &mut Engine, elapsed: Duration) -> Vec<Event> {
    e.tick(TickInput {
        elapsed,
        ..TickInput::default()
    })
}

fn tick_at(e: &mut Engine, elapsed: Duration, metres: u32) -> Vec<Event> {
    e.tick(TickInput {
        elapsed,
        total_distance: Some(Distance::from_metres(metres)),
        speed: None,
    })
}

/// Ticks in `step` until finished, at most `limit` ticks. Returns every event with the active
/// time after the tick that produced it.
fn run(e: &mut Engine, step: Duration, limit: u32) -> Vec<(Duration, Event)> {
    let mut out = Vec::new();
    for _ in 0..limit {
        if let Phase::Finished(_) = e.phase() {
            break;
        }
        let events = tick(e, step);
        let now = e.snapshot().active_time;
        out.extend(events.into_iter().map(|ev| (now, ev)));
    }
    out
}

fn started_steps(events: &[(Duration, Event)]) -> Vec<StepInfo> {
    events
        .iter()
        .filter_map(|(_, ev)| match ev {
            Event::StepStarted(info) => Some(*info),
            _ => None,
        })
        .collect()
}

fn ended(events: &[Event]) -> Vec<StepResult> {
    events
        .iter()
        .filter_map(|ev| match ev {
            Event::StepEnded(r) => Some(*r),
            _ => None,
        })
        .collect()
}

fn kmh(centi: u16) -> Option<Speed> {
    Some(Speed::from_centi_kmh(centi))
}

fn mmss(m: u64, s: u64) -> Duration {
    Duration::from_secs(m * 60 + s)
}

fn reference_run(skip_last_recovery: bool) -> (Engine, Vec<(Duration, Event)>) {
    let mut w = templates::reference(WorkoutId::from_u128(1));
    for block in &mut w.blocks {
        if let Block::Repeat(r) = block {
            r.skip_last_recovery = skip_last_recovery;
        }
    }
    let mut e = engine_for(&w);
    let first = e.start().expect("ready");
    let mut events: Vec<_> = first.into_iter().map(|ev| (Duration::ZERO, ev)).collect();
    events.extend(run(&mut e, SEC, 10_000));
    (e, events)
}

#[test]
fn reference_workout_runs_end_to_end_in_58_40_with_9_recoveries() {
    let (e, events) = reference_run(true);
    let snap = e.snapshot();
    assert_eq!(snap.phase, Phase::Finished(FinishReason::Completed));
    assert_eq!(snap.active_time, mmss(58, 40));
    assert_eq!(snap.steps_done, 21);
    let steps = started_steps(&events);
    let kinds: Vec<StepKind> = steps.iter().map(|s| s.kind).collect();
    let mut expected = vec![StepKind::Warmup];
    for rep in 0..10 {
        expected.push(StepKind::Work);
        if rep < 9 {
            expected.push(StepKind::Recover);
        }
    }
    expected.push(StepKind::Cooldown);
    assert_eq!(kinds, expected);
    assert_eq!(
        steps.iter().map(|s| s.index).collect::<Vec<_>>(),
        (0..21).collect::<Vec<_>>()
    );
    // Last event is the finish, at 58:40.
    assert_eq!(
        events.last(),
        Some(&(mmss(58, 40), Event::Finished(FinishReason::Completed)))
    );
}

#[test]
fn reference_workout_speeds_on_a_tenth_grid() {
    let (_, events) = reference_run(true);
    let steps = started_steps(&events);
    let speed_of = |kind| {
        steps
            .iter()
            .find(|s| s.kind == kind)
            .and_then(|s| s.speed.speed())
    };
    assert_eq!(speed_of(StepKind::Warmup), kmh(800));
    assert_eq!(speed_of(StepKind::Work), kmh(1090));
    assert_eq!(speed_of(StepKind::Recover), kmh(670));
    assert_eq!(speed_of(StepKind::Cooldown), kmh(800));
}

#[test]
fn reference_workout_without_skip_has_10_recoveries() {
    let (e, events) = reference_run(false);
    assert_eq!(e.snapshot().active_time, mmss(61, 40));
    let recoveries = started_steps(&events)
        .iter()
        .filter(|s| s.kind == StepKind::Recover)
        .count();
    assert_eq!(recoveries, 10);
}

#[test]
fn ready_engine_desires_nothing_and_ignores_ticks() {
    let mut e = engine_for(&workout("1:00@5:00"));
    assert_eq!(e.desired(), Desired::default());
    assert!(tick(&mut e, mmss(5, 0)).is_empty());
    assert_eq!(e.snapshot().active_time, Duration::ZERO);
    assert_eq!(e.phase(), Phase::Ready);
}

#[test]
fn start_emits_the_first_step_and_desires_its_target() {
    let mut e = engine_for(&workout("1:00@4:30,2%"));
    let events = e.start().expect("ready");
    assert!(matches!(events.as_slice(), [Event::StepStarted(info)] if info.index == 0));
    let desired = e.desired();
    assert_eq!(desired.speed, kmh(1330));
    assert_eq!(desired.incline, Some(Incline::from_deci_percent(20)));
}

#[test]
fn start_twice_is_refused() {
    let mut e = started("1:00@5:00");
    assert_eq!(e.start(), Err(CommandError::WrongPhase(Phase::Running)));
}

#[test]
fn commands_before_start_are_refused() {
    let mut e = engine_for(&workout("1:00@5:00"));
    let ready = Err(CommandError::WrongPhase(Phase::Ready));
    assert_eq!(e.pause(), ready.map(|()| Vec::new()));
    assert_eq!(e.skip(), ready.map(|()| Vec::new()));
    assert_eq!(e.extend_step(), ready);
}

#[test]
fn empty_workout_cannot_start() {
    let w = Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: vec![],
    };
    let got = Engine::new(
        &w,
        PaceTable::new(),
        EngineConfig::default(),
        TodayOffset::NONE,
    );
    assert_eq!(got.err(), Some(StartError::NoSteps));
}

#[test]
fn skip_goes_to_the_next_step() {
    let mut e = started("10:00@5:00 + 1:00@4:00");
    tick(&mut e, mmss(2, 0));
    let events = e.skip().expect("running");
    let ends = ended(&events);
    assert_eq!(ends.len(), 1);
    assert_eq!(
        ends.first().map(|r| (r.reason, r.elapsed)),
        Some((StepEndReason::Skipped, mmss(2, 0)))
    );
    assert!(matches!(events.last(), Some(Event::StepStarted(info)) if info.index == 1));
    assert_eq!(e.snapshot().step_remaining, Remaining::Time(mmss(1, 0)));
}

#[test]
fn skip_on_the_last_step_finishes() {
    let mut e = started("1:00@5:00");
    let events = e.skip().expect("running");
    assert_eq!(
        events.last(),
        Some(&Event::Finished(FinishReason::Completed))
    );
    assert_eq!(
        e.skip(),
        Err(CommandError::WrongPhase(Phase::Finished(
            FinishReason::Completed
        )))
    );
}

#[test]
fn skip_while_paused_stays_paused() {
    let mut e = started("1:00@5:00 + 1:00@5:00");
    e.pause().expect("running");
    e.skip().expect("paused");
    assert_eq!(e.phase(), Phase::Paused);
    assert_eq!(e.snapshot().current.map(|c| c.index), Some(1));
}

#[test]
fn pause_holds_the_step_timer_and_resume_continues() {
    let mut e = started("1:00@5:00 + 1:00@5:00");
    tick(&mut e, Duration::from_secs(20));
    assert_eq!(e.pause(), Ok(vec![Event::Paused]));
    assert!(tick(&mut e, mmss(10, 0)).is_empty());
    let snap = e.snapshot();
    assert_eq!(snap.step_elapsed, Duration::from_secs(20));
    assert_eq!(snap.paused_time, mmss(10, 0));
    assert_eq!(snap.active_time, Duration::from_secs(20));
    assert_eq!(e.resume(), Ok(vec![Event::Resumed]));
    tick(&mut e, Duration::from_secs(40));
    assert_eq!(e.snapshot().current.map(|c| c.index), Some(1));
}

#[test]
fn pause_twice_and_resume_while_running_are_refused() {
    let mut e = started("1:00@5:00");
    assert_eq!(e.resume(), Err(CommandError::WrongPhase(Phase::Running)));
    e.pause().expect("running");
    assert_eq!(e.pause(), Err(CommandError::WrongPhase(Phase::Paused)));
}

#[test]
fn distance_while_paused_does_not_count() {
    let mut e = started("1km@5:00");
    tick_at(&mut e, SEC, 0);
    tick_at(&mut e, SEC, 100);
    e.pause().expect("running");
    tick_at(&mut e, SEC, 400);
    e.resume().expect("paused");
    tick_at(&mut e, SEC, 450);
    assert_eq!(
        e.snapshot().step_remaining,
        Remaining::Distance(Distance::from_metres(850))
    );
}

#[test]
fn stop_ends_the_step_and_the_run() {
    let mut e = started("1:00@5:00 + 1:00@5:00");
    tick(&mut e, Duration::from_secs(5));
    let events = e.stop().expect("running");
    assert_eq!(
        ended(&events).first().map(|r| r.reason),
        Some(StepEndReason::Stopped)
    );
    assert_eq!(events.last(), Some(&Event::Finished(FinishReason::Stopped)));
    assert_eq!(e.desired(), Desired::default());
    assert!(tick(&mut e, mmss(1, 0)).is_empty());
    assert_eq!(
        e.stop(),
        Err(CommandError::WrongPhase(Phase::Finished(
            FinishReason::Stopped
        )))
    );
}

#[test]
fn stop_before_start_finishes_without_a_step_result() {
    let mut e = engine_for(&workout("1:00@5:00"));
    assert_eq!(e.stop(), Ok(vec![Event::Finished(FinishReason::Stopped)]));
}

#[test]
fn extend_adds_30_seconds_to_a_time_step() {
    let mut e = started("1:00@5:00 + 1:00@4:00");
    tick(&mut e, Duration::from_secs(50));
    e.extend_step().expect("time step");
    assert_eq!(
        e.snapshot().step_remaining,
        Remaining::Time(Duration::from_secs(40))
    );
    tick(&mut e, Duration::from_secs(39));
    assert_eq!(e.snapshot().current.map(|c| c.index), Some(0));
    let events = tick(&mut e, SEC);
    assert_eq!(
        ended(&events).first().map(|r| r.elapsed),
        Some(Duration::from_secs(90))
    );
}

#[test]
fn extend_rearms_the_countdown() {
    let mut e = started("0:20@5:00 + 1:00@4:00");
    let first = tick(&mut e, Duration::from_secs(17));
    assert!(first.contains(&Event::Countdown(3)));
    e.extend_step().expect("time step");
    let again = tick(&mut e, Duration::from_secs(30));
    assert!(again.contains(&Event::Countdown(3)));
}

#[test]
fn extend_a_distance_or_open_step_is_refused() {
    let mut e = started("1km@5:00 + open@keep");
    assert_eq!(e.extend_step(), Err(CommandError::NotTimeStep));
    e.skip().expect("running");
    assert_eq!(e.extend_step(), Err(CommandError::NotTimeStep));
}

#[test]
fn one_more_rep_adds_a_round_and_brings_back_the_last_recovery() {
    let mut w = templates::reference(WorkoutId::from_u128(1));
    w.blocks.truncate(2);
    let mut e = engine_for(&w);
    e.start().expect("ready");
    // Warm-up + 9 rounds + rep 10 halfway.
    tick(
        &mut e,
        mmss(15, 0) + mmss(3, 40) * 9 + Duration::from_secs(20),
    );
    let snap = e.snapshot();
    assert_eq!(
        snap.current
            .and_then(|c| c.repeat)
            .map(|r| (r.round, r.rounds)),
        Some((10, 10))
    );
    assert_eq!(snap.total_steps, 20);
    e.add_rep().expect("in repeat");
    assert_eq!(e.snapshot().total_steps, 22);
    let events = run(&mut e, SEC, 10_000);
    let kinds: Vec<StepKind> = started_steps(&events).iter().map(|s| s.kind).collect();
    assert_eq!(kinds, vec![StepKind::Recover, StepKind::Work]);
    assert_eq!(
        e.snapshot().active_time,
        mmss(15, 0) + mmss(3, 40) * 10 + Duration::from_secs(40)
    );
}

#[test]
fn groups_in_a_group_run_round_by_round_and_skip_their_last_recoveries() {
    let mut e = started("1:00@6:00 + 2x(2x(0:10@4:00 + 0:20@7:00) + 0:30@8:00) + 1:00@6:30");
    assert_eq!(e.snapshot().total_steps, 9);
    let events = run(&mut e, SEC, 10_000);
    let steps = started_steps(&events);
    let secs: Vec<u64> = steps
        .iter()
        .map(|s| match s.end {
            StepEnd::Time(t) => t.as_secs(),
            StepEnd::Distance(_) | StepEnd::Open => 0,
        })
        .collect();
    // The first step started with `start`, before the run.
    assert_eq!(secs, [10, 20, 10, 30, 10, 20, 10, 60]);
    let rounds: Vec<_> = steps
        .iter()
        .map(|s| {
            s.repeat
                .map(|r| (r.round, r.rounds, r.outer.map(|o| (o.round, o.rounds))))
        })
        .collect();
    assert_eq!(
        rounds,
        [
            Some((1, 2, Some((1, 2)))),
            Some((1, 2, Some((1, 2)))),
            Some((2, 2, Some((1, 2)))),
            Some((1, 2, None)),
            Some((1, 2, Some((2, 2)))),
            Some((1, 2, Some((2, 2)))),
            Some((2, 2, Some((2, 2)))),
            None,
        ]
    );
    assert_eq!(e.snapshot().active_time, Duration::from_secs(230));
}

#[test]
fn one_more_rep_in_a_group_in_a_group_lengthens_this_pass_only() {
    let mut e = started("2x(2x(0:10@4:00 + 0:20@7:00) + 0:30@8:00)");
    assert_eq!(e.snapshot().total_steps, 7);
    e.add_rep().expect("in repeat");
    assert_eq!(e.snapshot().total_steps, 9);
    let events = run(&mut e, SEC, 10_000);
    let secs: Vec<u64> = started_steps(&events)
        .iter()
        .map(|s| match s.end {
            StepEnd::Time(t) => t.as_secs(),
            StepEnd::Distance(_) | StepEnd::Open => 0,
        })
        .collect();
    // Three passes of the first round, two of the second as planned.
    assert_eq!(secs, [20, 10, 20, 10, 30, 10, 20, 10]);
}

#[test]
fn one_more_rep_on_the_rest_between_rounds_adds_a_round_of_the_outer_group() {
    let mut e = started("2x(2x(0:10@4:00 + 0:20@7:00) + 0:30@8:00)");
    tick(&mut e, Duration::from_secs(45));
    assert_eq!(
        e.snapshot()
            .current
            .and_then(|c| c.repeat)
            .map(|r| (r.round, r.rounds, r.outer)),
        Some((1, 2, None))
    );
    e.add_rep().expect("in the outer group");
    assert_eq!(e.snapshot().total_steps, 3 + 1 + 3 + 1 + 3);
}

#[test]
fn one_more_rep_outside_a_repeat_is_refused() {
    let mut e = started("1:00@5:00 + 2x(1:00@4:00 + 1:00@6:00)");
    assert_eq!(e.add_rep(), Err(CommandError::NotInRepeat));
}

#[test]
fn today_offset_at_start_shifts_every_pace_but_not_speeds() {
    let w = workout("1:00@5:30 + 1:00@12kmh");
    let offset = TodayOffset::from_secs_per_km(-5);
    let mut e = Engine::new(&w, PaceTable::new(), EngineConfig::default(), offset).expect("steps");
    e.start().expect("ready");
    // 5:25 = 325 s -> 11.08 km/h -> 11.1.
    assert_eq!(e.desired().speed, kmh(1110));
    assert_eq!(e.snapshot().next.and_then(|n| n.speed.speed()), kmh(1200));
}

#[test]
fn today_offset_mid_run_applies_to_the_current_step() {
    let mut e = started("10:00@5:30");
    tick(&mut e, mmss(1, 0));
    assert_eq!(e.desired().speed, kmh(1090));
    e.set_today_offset(TodayOffset::from_secs_per_km(5));
    // 5:35 = 335 s -> 10.75 km/h -> 10.7 (10.746 rounds down).
    assert_eq!(e.desired().speed, kmh(1070));
    assert_eq!(e.snapshot().today_offset.secs_per_km(), 5);
}

#[test]
fn today_offset_below_zero_pace_gives_no_speed() {
    let mut e = started("10:00@5:30");
    e.set_today_offset(TodayOffset::from_secs_per_km(-330));
    assert_eq!(e.desired().speed, None);
    assert_eq!(
        e.snapshot().current.map(|c| c.speed),
        Some(TargetSpeed::Unresolved(ResolveError::PaceOutOfRange))
    );
}

#[test]
fn named_pace_resolves_through_the_table() {
    let id = PaceId::from_u128(9);
    let mut table = PaceTable::new();
    table.insert(id, Pace::from_secs_per_km(270));
    let w = workout("1:00@#9");
    let mut e = Engine::new(&w, table, EngineConfig::default(), TodayOffset::NONE).expect("steps");
    e.start().expect("ready");
    assert_eq!(e.desired().speed, kmh(1330));
    assert_eq!(
        e.snapshot().current.map(|c| c.speed),
        Some(TargetSpeed::Speed {
            speed: Speed::from_centi_kmh(1330),
            belt_pace: Some(Pace::from_secs_per_km(271)),
        })
    );
}

#[test]
fn pace_zero_target_gives_no_speed() {
    let w = Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: vec![Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Open,
            Target::Pace(Pace::from_secs_per_km(0)),
        ))],
    };
    let mut e = engine_for(&w);
    e.start().expect("ready");
    assert_eq!(e.desired().speed, None);
}

#[test]
fn pace_max_target_gives_the_smallest_grid_speed() {
    let mut e = started("1:00@1092:15");
    assert_eq!(e.desired().speed, kmh(10));
    e.set_today_offset(TodayOffset::from_secs_per_km(i16::MAX));
    assert_eq!(e.desired().speed, kmh(10));
}

#[test]
fn increment_zero_means_hundredths() {
    let w = workout("1:00@4:30");
    let config = EngineConfig {
        speed_increment: Speed::ZERO,
        ..EngineConfig::default()
    };
    let mut e = Engine::new(&w, PaceTable::new(), config, TodayOffset::NONE).expect("steps");
    e.start().expect("ready");
    assert_eq!(e.desired().speed, kmh(1333));
}

#[test]
fn distance_step_ends_on_reported_distance_and_carries_the_overshoot() {
    let mut e = started("1km@4:10 + 800m@5:30");
    // The machine's counter does not start at zero.
    tick_at(&mut e, SEC, 5000);
    for i in 1..=249 {
        tick_at(&mut e, SEC, 5000 + i * 4);
    }
    assert_eq!(
        e.snapshot().step_remaining,
        Remaining::Distance(Distance::from_metres(4))
    );
    let events = tick_at(&mut e, SEC, 6003);
    let ends = ended(&events);
    assert_eq!(
        ends.first().map(|r| r.distance),
        Some(Distance::from_metres(1000))
    );
    // 3 m past the end already count for the 800 m step.
    assert_eq!(
        e.snapshot().step_remaining,
        Remaining::Distance(Distance::from_metres(797))
    );
}

#[test]
fn distance_step_without_reports_runs_until_skip() {
    let mut e = started("100m@5:00");
    tick(&mut e, mmss(600, 0));
    assert_eq!(e.phase(), Phase::Running);
    assert_eq!(e.snapshot().step_elapsed, mmss(600, 0));
}

#[test]
fn reported_distance_going_backwards_is_a_new_baseline() {
    let mut e = started("1km@5:00");
    tick_at(&mut e, SEC, 0);
    tick_at(&mut e, SEC, 300);
    tick_at(&mut e, SEC, 50);
    assert_eq!(
        e.snapshot().step_remaining,
        Remaining::Distance(Distance::from_metres(700))
    );
    tick_at(&mut e, SEC, 150);
    assert_eq!(
        e.snapshot().step_remaining,
        Remaining::Distance(Distance::from_metres(600))
    );
}

#[test]
fn reported_distance_jump_ends_every_step_it_covers() {
    let mut e = started("2x(1km@4:00 + 1km@6:00)");
    tick_at(&mut e, SEC, 0);
    let events = tick_at(&mut e, SEC, 2500);
    let distances: Vec<u32> = ended(&events).iter().map(|r| r.distance.metres()).collect();
    assert_eq!(distances, vec![1000, 1000]);
    assert_eq!(
        e.snapshot().step_remaining,
        Remaining::Distance(Distance::from_metres(500))
    );
}

#[test]
fn reported_distance_jump_to_max_saturates() {
    let mut e = started("1km@4:00 + open@keep");
    tick_at(&mut e, SEC, 0);
    tick_at(&mut e, SEC, u32::MAX);
    assert_eq!(e.snapshot().distance, Distance::from_metres(u32::MAX));
    assert_eq!(e.snapshot().current.map(|c| c.index), Some(1));
}

#[test]
fn console_override_keeps_the_timer_and_clears_on_the_next_step() {
    let mut e = started("1:00@5:00,2% + 1:00@4:00,3%");
    tick(&mut e, Duration::from_secs(10));
    e.console_override(ConsoleChange::Speed).expect("running");
    let desired = e.desired();
    assert_eq!(desired.speed, None);
    assert_eq!(desired.incline, Some(Incline::from_deci_percent(20)));
    assert!(e.snapshot().speed_overridden);
    tick(&mut e, Duration::from_secs(49));
    assert_eq!(e.snapshot().step_elapsed, Duration::from_secs(59));
    tick(&mut e, SEC);
    let snap = e.snapshot();
    assert!(!snap.speed_overridden);
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn console_incline_override_and_back_to_plan() {
    let mut e = started("1:00@5:00,2%");
    e.console_override(ConsoleChange::Incline).expect("running");
    assert_eq!(e.desired().incline, None);
    assert_eq!(e.desired().speed, kmh(1200));
    e.back_to_plan().expect("running");
    assert_eq!(e.desired().incline, Some(Incline::from_deci_percent(20)));
}

#[test]
fn the_plan_stays_known_while_the_console_overrides_it() {
    let mut e = started("1:00@5:00,2% + 1:00@4:00,3%");
    assert_eq!(e.planned(), e.desired(), "the same without an override");
    e.console_override(ConsoleChange::Speed).expect("running");
    e.console_override(ConsoleChange::Incline).expect("running");
    assert_eq!(e.desired(), Desired::default(), "nothing is desired");
    let planned = e.planned();
    assert_eq!(planned.speed, kmh(1200));
    assert_eq!(planned.incline, Some(Incline::from_deci_percent(20)));
    // The next step's plan after the boundary.
    tick(&mut e, Duration::from_secs(60));
    assert_eq!(e.planned().speed, kmh(1500));
}

#[test]
fn nothing_is_planned_before_the_start_and_after_the_end() {
    let mut e = engine_for(&workout("0:10@5:00"));
    assert_eq!(e.planned(), Desired::default(), "before the start");
    e.start().expect("ready");
    assert_eq!(e.planned().speed, kmh(1200));
    tick(&mut e, Duration::from_secs(10));
    assert_eq!(e.planned(), Desired::default(), "after the end");
}

#[test]
fn cues_fire_at_10_3_2_1_seconds_before_the_change() {
    let mut e = started("0:20@5:00 + 0:20@4:00");
    let events = run(&mut e, SEC, 21);
    let cues: Vec<(u64, Event)> = events
        .into_iter()
        .filter(|(_, ev)| matches!(ev, Event::NextStep(_) | Event::Countdown(_)))
        .map(|(t, ev)| (t.as_secs(), ev))
        .collect();
    let next = cues.first().and_then(|(_, ev)| match ev {
        Event::NextStep(Some(info)) => Some((info.index, info.speed.speed())),
        _ => None,
    });
    assert_eq!(next, Some((1, kmh(1500))));
    let times: Vec<u64> = cues.iter().map(|(t, _)| *t).collect();
    assert_eq!(times, vec![10, 17, 18, 19]);
    let counts: Vec<Event> = cues.iter().skip(1).map(|(_, ev)| *ev).collect();
    assert_eq!(
        counts,
        vec![
            Event::Countdown(3),
            Event::Countdown(2),
            Event::Countdown(1)
        ]
    );
}

#[test]
fn last_step_announces_the_end() {
    let mut e = started("0:20@5:00");
    let events = tick(&mut e, Duration::from_secs(10));
    assert_eq!(events, vec![Event::NextStep(None)]);
}

#[test]
fn a_long_tick_fires_only_the_lowest_countdown() {
    let mut e = started("0:20@5:00 + 0:20@4:00");
    tick(&mut e, Duration::from_secs(16));
    // 4 s left, then 1.5 s left: 3 and 2 were both reached, only 2 fires.
    let events = tick(&mut e, Duration::from_millis(2500));
    assert_eq!(events, vec![Event::Countdown(2)]);
}

#[test]
fn a_step_shorter_than_the_lead_announces_at_its_start() {
    let mut e = started("0:20@5:00 + 0:05@4:00 + 1:00@6:00");
    let events = tick(&mut e, Duration::from_secs(20));
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, Event::NextStep(Some(i)) if i.index == 2))
    );
}

#[test]
fn open_step_has_no_cues_and_runs_until_skip() {
    let mut e = started("open@keep + 1:00@5:00");
    assert!(tick(&mut e, mmss(100, 0)).is_empty());
    assert_eq!(e.snapshot().step_remaining, Remaining::Open);
    assert_eq!(e.snapshot().step_progress, None);
    assert_eq!(e.desired().speed, None);
}

#[test]
fn distance_step_countdown_uses_the_reported_speed() {
    let mut e = started("1km@4:00 + 1:00@6:00");
    let at = |e: &mut Engine, m: u32| {
        e.tick(TickInput {
            elapsed: SEC,
            total_distance: Some(Distance::from_metres(m)),
            speed: Some(Speed::from_centi_kmh(1800)),
        })
    };
    at(&mut e, 0);
    // 18 km/h is 5 m/s: 50 m left is 10 s, 15 m left is 3 s.
    assert_eq!(at(&mut e, 950), vec![Event::NextStep(e.snapshot().next)]);
    assert_eq!(at(&mut e, 985), vec![Event::Countdown(3)]);
}

#[test]
fn zero_duration_step_passes_through_with_its_events() {
    let w = Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: vec![
            Block::Step(Step::new(
                StepKind::Work,
                StepEnd::Time(Duration::ZERO),
                Target::Keep,
            )),
            Block::Step(Step::new(StepKind::Work, StepEnd::Time(SEC), Target::Keep)),
        ],
    };
    let mut e = engine_for(&w);
    let events = e.start().expect("ready");
    let ends = ended(&events);
    assert_eq!(
        ends.first().map(|r| (r.index, r.elapsed)),
        Some((0, Duration::ZERO))
    );
    assert_eq!(e.snapshot().current.map(|c| c.index), Some(1));
}

#[test]
fn zero_distance_step_passes_through_without_reports() {
    let w = Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: vec![
            Block::Step(Step::new(StepKind::Work, StepEnd::Time(SEC), Target::Keep)),
            Block::Step(Step::new(
                StepKind::Work,
                StepEnd::Distance(Distance::ZERO),
                Target::Keep,
            )),
        ],
    };
    let mut e = engine_for(&w);
    e.start().expect("ready");
    let events = tick(&mut e, SEC);
    assert_eq!(ended(&events).len(), 2);
    assert_eq!(
        events.last(),
        Some(&Event::Finished(FinishReason::Completed))
    );
}

#[test]
fn tick_of_zero_changes_nothing() {
    let mut e = started("1:00@5:00");
    let before = e.snapshot();
    assert!(tick(&mut e, Duration::ZERO).is_empty());
    assert_eq!(e.snapshot(), before);
}

#[test]
fn tick_of_duration_max_runs_the_whole_workout() {
    let mut e = engine_for(&templates::reference(WorkoutId::from_u128(1)));
    e.start().expect("ready");
    let events = tick(&mut e, Duration::MAX);
    assert_eq!(ended(&events).len(), 21);
    assert_eq!(
        events.last(),
        Some(&Event::Finished(FinishReason::Completed))
    );
    assert_eq!(e.snapshot().active_time, Duration::MAX);
    assert!(tick(&mut e, Duration::MAX).is_empty());
}

#[test]
fn tick_of_duration_max_on_an_open_step_saturates() {
    let mut e = started("open@keep");
    tick(&mut e, Duration::MAX);
    tick(&mut e, Duration::MAX);
    assert_eq!(e.snapshot().step_elapsed, Duration::MAX);
}

#[test]
fn a_tick_spanning_several_steps_emits_every_transition() {
    let mut e = engine_for(&templates::reference(WorkoutId::from_u128(1)));
    e.start().expect("ready");
    let events = tick(&mut e, mmss(16, 0));
    let ends: Vec<(u64, Duration)> = ended(&events)
        .iter()
        .map(|r| (r.index, r.elapsed))
        .collect();
    assert_eq!(ends, vec![(0, mmss(15, 0)), (1, Duration::from_secs(40))]);
    let snap = e.snapshot();
    assert_eq!(snap.current.map(|c| c.kind), Some(StepKind::Recover));
    assert_eq!(snap.step_elapsed, Duration::from_secs(20));
    // No cues for the steps that ended inside the tick.
    assert!(
        !events
            .iter()
            .any(|ev| matches!(ev, Event::Countdown(_) | Event::NextStep(_)))
    );
}

#[test]
fn transitions_per_call_are_bounded_and_the_rest_follows() {
    let w = Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: vec![Block::Repeat(Repeat {
            count: NonZeroU16::MAX,
            steps: vec![Step::new(
                StepKind::Work,
                StepEnd::Time(Duration::ZERO),
                Target::Keep,
            )],
            skip_last_recovery: true,
        })],
    };
    let mut e = engine_for(&w);
    let mut total = ended(&e.start().expect("ready")).len();
    assert_eq!(total, MAX_TRANSITIONS_PER_CALL as usize);
    let mut calls = 1;
    while e.phase() == Phase::Running && calls < 1000 {
        let n = ended(&tick(&mut e, Duration::ZERO)).len();
        assert!(n <= MAX_TRANSITIONS_PER_CALL as usize);
        total += n;
        calls += 1;
    }
    assert_eq!(total, usize::from(u16::MAX));
    assert_eq!(calls, 66);
    assert_eq!(e.phase(), Phase::Finished(FinishReason::Completed));
}

#[test]
fn backlog_time_is_not_lost_when_the_cap_is_hit() {
    let w = Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: vec![
            Block::Repeat(Repeat {
                count: NonZeroU16::new(1500).expect("non-zero"),
                steps: vec![Step::new(
                    StepKind::Work,
                    StepEnd::Time(Duration::from_millis(1)),
                    Target::Keep,
                )],
                skip_last_recovery: true,
            }),
            Block::Step(Step::new(StepKind::Work, StepEnd::Open, Target::Keep)),
        ],
    };
    let mut e = engine_for(&w);
    e.start().expect("ready");
    tick(&mut e, Duration::from_secs(2));
    assert_eq!(e.snapshot().steps_done, u64::from(MAX_TRANSITIONS_PER_CALL));
    tick(&mut e, Duration::ZERO);
    let snap = e.snapshot();
    assert_eq!(snap.steps_done, 1500);
    // 2 s minus the 1.5 s of the short steps went to the open step.
    assert_eq!(snap.step_elapsed, Duration::from_millis(500));
}

#[test]
fn repeat_count_max_starts_without_expanding() {
    let w = workout("10:00@6:00 + 65535x(0:40@3:35 + 3:00@6:35) + 10:00@6:00");
    let mut e = engine_for(&w);
    e.start().expect("ready");
    let snap = e.snapshot();
    assert_eq!(snap.total_steps, 2 * u64::from(u16::MAX) + 1);
    let expect = mmss(20, 0) + mmss(3, 40) * u32::from(u16::MAX) - mmss(3, 0);
    assert_eq!(snap.planned_time_left, expect);
}

#[test]
fn snapshot_progress_and_planned_time_left() {
    let mut e = started("1:00@5:00 + 1km@5:00 + 2:00@5:00");
    tick(&mut e, Duration::from_secs(15));
    let snap = e.snapshot();
    assert_eq!(snap.step_progress, Some(250));
    assert_eq!(snap.planned_time_left, Duration::from_secs(45 + 120));
    assert_eq!(
        snap.next.map(|n| n.end),
        Some(StepEnd::Distance(Distance::from_metres(1000)))
    );
    assert_eq!(snap.steps_done, 0);
    assert_eq!(snap.total_steps, 3);
}

#[test]
fn current_step_exposes_the_note() {
    let mut w = workout("1:00@5:00");
    if let Some(Block::Step(s)) = w.blocks.first_mut() {
        s.note = Some("relax the shoulders".to_owned());
    }
    let e = engine_for(&w);
    assert_eq!(
        e.current_step().and_then(|s| s.note.as_deref()),
        Some("relax the shoulders")
    );
}

#[test]
fn backlog_survives_pause_and_resume() {
    let w = Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: vec![
            Block::Repeat(Repeat {
                count: NonZeroU16::new(1500).expect("non-zero"),
                steps: vec![Step::new(
                    StepKind::Work,
                    StepEnd::Time(Duration::from_millis(1)),
                    Target::Keep,
                )],
                skip_last_recovery: true,
            }),
            Block::Step(Step::new(StepKind::Work, StepEnd::Open, Target::Keep)),
        ],
    };
    let mut e = engine_for(&w);
    e.start().expect("ready");
    tick(&mut e, Duration::from_secs(2));
    e.pause().expect("running");
    tick(&mut e, Duration::from_secs(60));
    e.resume().expect("paused");
    let snap = e.snapshot();
    assert_eq!(snap.steps_done, 1500);
    assert_eq!(snap.step_elapsed, Duration::from_millis(500));
}

// --- ramp lead ----------------------------------------------------------------------------

/// A lead at `rate` (0.01 km/h per second) without latency, so the lead time is the plain
/// speed difference over the rate.
fn lead(rate: u16) -> RampLead {
    RampLead {
        rate: RampRate::from_centi_kmh_per_s(rate),
        latency: Duration::ZERO,
        speed_limit: None,
    }
}

/// A started engine with the ramp lead on at 1.00 km/h per second.
fn led(text: &str) -> Engine {
    led_workout(&workout(text))
}

fn led_workout(w: &Workout) -> Engine {
    let config = EngineConfig {
        ramp_lead: Some(lead(100)),
        ..EngineConfig::default()
    };
    let mut e = Engine::new(w, PaceTable::new(), config, TodayOffset::NONE).expect("has steps");
    e.start().expect("ready");
    e
}

/// The workout of `text` with the end of its top-level step `index` replaced.
fn with_end(text: &str, index: usize, end: StepEnd) -> Workout {
    let mut w = workout(text);
    match w.blocks.get_mut(index) {
        Some(Block::Step(step)) => step.end = end,
        _ => unreachable!("block {index} is a single step"),
    }
    w
}

fn tick_moving(e: &mut Engine, elapsed: Duration, metres: u32, speed: u16) -> Vec<Event> {
    e.tick(TickInput {
        elapsed,
        total_distance: Some(Distance::from_metres(metres)),
        speed: kmh(speed),
    })
}

const MS: Duration = Duration::from_millis(1);

#[test]
fn lead_time_is_the_speed_difference_over_the_rate_plus_the_latency() {
    let from = Speed::from_centi_kmh(910);
    let to = Speed::from_centi_kmh(1670);
    // 7.60 km/h at 1.00 km/h per second.
    assert_eq!(
        lead(100).lead_time(from, to),
        Some(Duration::from_millis(7600))
    );
    let with_latency = RampLead::new(RampRate::DEFAULT);
    assert_eq!(with_latency.latency, Duration::from_millis(200));
    assert_eq!(
        with_latency.lead_time(from, to),
        Some(Duration::from_millis(7800))
    );
    // Rounded up to a millisecond: 0.01 km/h at 3.00 km/h per second is 3.33 ms.
    let one = Speed::from_centi_kmh(911);
    assert_eq!(
        lead(300).lead_time(from, one),
        Some(Duration::from_millis(4))
    );
}

#[test]
fn lead_time_is_none_for_an_equal_or_lower_speed() {
    let at = Speed::from_centi_kmh(1000);
    assert_eq!(lead(100).lead_time(at, at), None);
    assert_eq!(lead(100).lead_time(at, Speed::from_centi_kmh(999)), None);
    assert_eq!(lead(100).lead_time(Speed::ZERO, Speed::ZERO), None);
}

#[test]
fn lead_time_is_capped_at_the_maximum_lead() {
    let from = Speed::from_centi_kmh(1000);
    // 6.00 km/h at the slowest rate is exactly 30 s; one more hundredth is still 30 s.
    assert_eq!(
        lead(20).lead_time(from, Speed::from_centi_kmh(1600)),
        Some(MAX_RAMP_LEAD)
    );
    assert_eq!(
        lead(20).lead_time(from, Speed::from_centi_kmh(1601)),
        Some(MAX_RAMP_LEAD)
    );
    assert_eq!(
        lead(20).lead_time(from, Speed::from_centi_kmh(1599)),
        Some(Duration::from_millis(29_950))
    );
    // The largest values do not overflow, with any latency.
    let slowest = RampLead {
        latency: Duration::MAX,
        ..lead(0)
    };
    assert_eq!(
        slowest.lead_time(Speed::ZERO, Speed::from_centi_kmh(u16::MAX)),
        Some(MAX_RAMP_LEAD)
    );
}

#[test]
fn lead_time_counts_only_the_rise_below_the_speed_limit() {
    let limited = RampLead {
        speed_limit: kmh(1200),
        ..lead(100)
    };
    let from = Speed::from_centi_kmh(1000);
    // The target is ramped to no further than the limit: 2.00 km/h, not 5.00.
    assert_eq!(
        limited.lead_time(from, Speed::from_centi_kmh(1500)),
        Some(2 * SEC)
    );
    // At or above the limit already: nothing to lead.
    assert_eq!(
        limited.lead_time(Speed::from_centi_kmh(1200), Speed::from_centi_kmh(1500)),
        None
    );
    assert_eq!(
        limited.lead_time(Speed::from_centi_kmh(1300), Speed::from_centi_kmh(1500)),
        None
    );
}

#[test]
fn lead_starts_exactly_the_ramp_time_before_a_faster_time_step() {
    // 10.0 to 15.0 km/h at 1.00 km/h per second: 5 s.
    let mut e = led("1:00@6:00 + 0:40@4:00");
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, Duration::from_secs(55) - MS);
    assert_eq!(e.desired().speed, kmh(1000));
    assert_eq!(e.snapshot().lead_speed, None);
    tick(&mut e, MS);
    assert_eq!(e.desired().speed, kmh(1500));
    assert_eq!(e.snapshot().lead_speed, kmh(1500));
    // The step itself is untouched: same index, same time left, and it ends on time.
    let snap = e.snapshot();
    assert_eq!(snap.current.map(|s| s.index), Some(0));
    assert_eq!(snap.step_remaining, Remaining::Time(5 * SEC));
    let events = tick(&mut e, 5 * SEC);
    assert_eq!(ended(&events).first().map(|r| r.elapsed), Some(60 * SEC));
    // In the step the speed is its own target and no lead is shown.
    assert_eq!(e.desired().speed, kmh(1500));
    assert_eq!(e.snapshot().lead_speed, None);
}

#[test]
fn lead_is_shortened_to_a_step_that_is_shorter_than_the_ramp() {
    // The ramp needs 5 s, the step lasts 3 s: led from its start.
    let e = led("0:03@6:00 + 0:40@4:00");
    assert_eq!(e.desired().speed, kmh(1500));
    assert_eq!(e.snapshot().lead_speed, kmh(1500));
    assert_eq!(e.snapshot().step_remaining, Remaining::Time(3 * SEC));
}

#[test]
fn no_lead_towards_a_slower_or_equal_step() {
    let mut e = led("0:40@4:00 + 1:00@6:00 + 1:00@6:00");
    for _ in 0..39 {
        tick(&mut e, SEC);
        assert_eq!(e.desired().speed, kmh(1500));
    }
    tick(&mut e, Duration::from_millis(999));
    // Full pace to the last millisecond, then the slower step.
    assert_eq!(e.desired().speed, kmh(1500));
    assert_eq!(e.snapshot().lead_speed, None);
    tick(&mut e, MS);
    assert_eq!(e.desired().speed, kmh(1000));
    // Equal speeds: nothing to lead.
    tick(&mut e, Duration::from_millis(59_999));
    assert_eq!(e.snapshot().lead_speed, None);
}

#[test]
fn no_lead_when_it_is_not_configured() {
    let mut e = started("1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_millis(59_999));
    assert_eq!(e.desired().speed, kmh(1000));
    assert_eq!(e.snapshot().lead_speed, None);
    tick(&mut e, MS);
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn nothing_is_desired_before_the_start_even_with_a_first_step_shorter_than_the_lead() {
    let config = EngineConfig {
        ramp_lead: Some(lead(100)),
        ..EngineConfig::default()
    };
    let w = workout("0:03@6:00 + 0:40@4:00");
    let mut e = Engine::new(&w, PaceTable::new(), config, TodayOffset::NONE).expect("has steps");
    tick(&mut e, SEC);
    assert_eq!(e.phase(), Phase::Ready);
    assert_eq!(e.desired(), Desired::default());
    assert_eq!(e.snapshot().lead_speed, None);
}

#[test]
fn led_speed_is_not_cut_to_the_speed_limit_and_the_lead_is_sized_by_it() {
    // The limit only sizes the lead (2 s for the rise to 12.0); clamping the 15.0 km/h target
    // stays the controller's job.
    let mut e = led("1:00@6:00 + 0:40@4:00");
    e.set_ramp_lead(Some(RampLead {
        speed_limit: kmh(1200),
        ..lead(100)
    }));
    tick(&mut e, Duration::from_secs(58) - MS);
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, MS);
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn only_the_speed_is_led_never_the_incline() {
    let mut e = led("1:00@6:00,1% + 0:40@4:00,5%");
    tick(&mut e, Duration::from_secs(56));
    assert_eq!(e.desired().speed, kmh(1500));
    assert_eq!(e.desired().incline, Some(Incline::from_deci_percent(10)));
}

#[test]
fn console_speed_override_during_a_lead_cancels_it_for_this_boundary() {
    let mut e = led("1:00@6:00 + 0:40@4:00 + 1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    assert_eq!(e.desired().speed, kmh(1500));
    e.console_override(ConsoleChange::Speed).expect("running");
    assert_eq!(e.desired().speed, None);
    assert_eq!(e.snapshot().lead_speed, None);
    // "Back to plan" brings the step's own target back, not the lead.
    e.back_to_plan().expect("running");
    tick(&mut e, 2 * SEC);
    assert_eq!(e.desired().speed, kmh(1000));
    // The next step starts normally, and the boundary after it is led again.
    tick(&mut e, 2 * SEC);
    assert_eq!(e.desired().speed, kmh(1500));
    tick(&mut e, Duration::from_secs(40 + 56));
    assert_eq!(e.snapshot().current.map(|s| s.index), Some(2));
    assert_eq!(e.snapshot().lead_speed, kmh(1500));
}

#[test]
fn console_speed_override_before_the_lead_prevents_it() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, 10 * SEC);
    e.console_override(ConsoleChange::Speed).expect("running");
    tick(&mut e, Duration::from_secs(49));
    assert_eq!(e.desired().speed, None);
    assert_eq!(e.snapshot().lead_speed, None);
}

#[test]
fn console_incline_override_does_not_touch_the_lead() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    e.console_override(ConsoleChange::Incline).expect("running");
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn pause_during_a_lead_cancels_it_and_resume_does_not_start_it_again() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    assert_eq!(e.desired().speed, kmh(1500));
    e.pause().expect("running");
    // While paused the step's own target is reported, as without the lead.
    assert_eq!(e.desired().speed, kmh(1000));
    assert_eq!(e.snapshot().lead_speed, None);
    tick(&mut e, 30 * SEC);
    e.resume().expect("paused");
    tick(&mut e, 3 * SEC);
    assert_eq!(e.desired().speed, kmh(1000));
    assert_eq!(e.snapshot().step_remaining, Remaining::Time(SEC));
    // The step starts on time and ramps from there.
    tick(&mut e, SEC);
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn pause_before_the_lead_leaves_it_to_start_when_due_after_resume() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, 30 * SEC);
    e.pause().expect("running");
    tick(&mut e, 60 * SEC);
    assert_eq!(e.desired().speed, kmh(1000));
    e.resume().expect("paused");
    tick(&mut e, 24 * SEC);
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, SEC);
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn skip_during_a_lead_starts_the_step_the_lead_already_asked_for() {
    let mut e = led("1:00@6:00 + 0:40@4:00 + 1:00@6:00");
    tick(&mut e, Duration::from_secs(56));
    let events = e.skip().expect("running");
    assert_eq!(
        ended(&events).first().map(|r| r.reason),
        Some(StepEndReason::Skipped)
    );
    let snap = e.snapshot();
    assert_eq!(snap.current.map(|s| s.index), Some(1));
    assert_eq!(snap.lead_speed, None);
    assert_eq!(e.desired().speed, kmh(1500));
    // The skipped-to step is a full step with its own, later boundary: no lead downwards.
    tick(&mut e, Duration::from_millis(39_999));
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn skip_long_before_a_boundary_leads_nothing_early() {
    let mut e = led("1:00@6:00 + 5:00@6:00 + 0:40@4:00");
    tick(&mut e, 10 * SEC);
    e.skip().expect("running");
    assert_eq!(e.desired().speed, kmh(1000));
    assert_eq!(e.snapshot().lead_speed, None);
}

#[test]
fn stop_during_a_lead_ends_all_desire() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    e.stop().expect("running");
    assert_eq!(e.desired(), Desired::default());
    assert_eq!(e.snapshot().lead_speed, None);
}

#[test]
fn cancel_lead_ends_it_for_this_boundary_only() {
    let mut e = led("1:00@6:00 + 0:40@4:00 + 1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    e.cancel_lead();
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, Duration::from_millis(3999));
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, MS);
    assert_eq!(e.desired().speed, kmh(1500));
    // Cancelled ahead of its window in the third step: no lead there either.
    tick(&mut e, 41 * SEC);
    e.cancel_lead();
    tick(&mut e, Duration::from_millis(58_999));
    assert_eq!(e.snapshot().current.map(|s| s.index), Some(2));
    assert_eq!(e.desired().speed, kmh(1000));
}

#[test]
fn extending_the_step_takes_the_lead_back_until_the_new_end() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    assert_eq!(e.desired().speed, kmh(1500));
    e.extend_step().expect("time step");
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, 28 * SEC);
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, SEC);
    assert_eq!(e.snapshot().step_remaining, Remaining::Time(5 * SEC));
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn distance_step_is_led_on_the_time_estimated_from_the_reported_speed() {
    // 10.0 km/h is 2.78 m/s; the 5 s ramp is due with 13.9 m to go.
    let mut e = led("1km@6:00 + 0:40@4:00");
    tick_moving(&mut e, SEC, 0, 1000);
    tick_moving(&mut e, SEC, 986, 1000);
    // 14 m left: 5.04 s.
    assert_eq!(e.desired().speed, kmh(1000));
    tick_moving(&mut e, SEC, 987, 1000);
    // 13 m left: 4.68 s.
    assert_eq!(e.desired().speed, kmh(1500));
    // A slower reading afterwards does not take the lead back.
    tick_moving(&mut e, SEC, 988, 500);
    assert_eq!(e.desired().speed, kmh(1500));
    let events = tick_moving(&mut e, SEC, 1000, 1400);
    assert_eq!(ended(&events).len(), 1);
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn distance_step_without_a_usable_speed_is_not_led() {
    // No speed reported at all.
    let mut e = led("1km@6:00 + 0:40@4:00");
    tick_at(&mut e, SEC, 0);
    tick_at(&mut e, SEC, 999);
    assert_eq!(e.desired().speed, kmh(1000));
    // A standing belt: the time left cannot be told.
    let mut e = led("1km@6:00 + 0:40@4:00");
    tick_moving(&mut e, SEC, 0, 0);
    tick_moving(&mut e, SEC, 999, 0);
    assert_eq!(e.desired().speed, kmh(1000));
}

#[test]
fn open_step_is_not_led() {
    let mut e = led("open@6:00 + 0:40@4:00");
    tick_moving(&mut e, mmss(100, 0), 5000, 1000);
    assert_eq!(e.desired().speed, kmh(1000));
    assert_eq!(e.snapshot().lead_speed, None);
}

#[test]
fn keep_step_is_led_from_the_reported_speed_or_not_at_all() {
    // Belt reported at 10.0 km/h: the rise to 15.0 needs 5 s.
    let mut e = led("1:00@keep + 0:40@4:00");
    tick_moving(&mut e, Duration::from_secs(55) - MS, 0, 1000);
    assert_eq!(e.desired().speed, None);
    tick_moving(&mut e, MS, 0, 1000);
    assert_eq!(e.desired().speed, kmh(1500));
    // No speed reported: where the ramp starts is unknown, so no lead.
    let mut e = led("1:00@keep + 0:40@4:00");
    tick(&mut e, Duration::from_millis(59_999));
    assert_eq!(e.desired().speed, None);
}

#[test]
fn zero_length_next_step_is_not_led_to() {
    let zero_time = with_end(
        "1:00@6:00 + 0:40@4:00 + 1:00@6:00",
        1,
        StepEnd::Time(Duration::ZERO),
    );
    let mut e = led_workout(&zero_time);
    tick(&mut e, Duration::from_millis(59_999));
    assert_eq!(e.desired().speed, kmh(1000));
    assert_eq!(e.snapshot().lead_speed, None);
    let zero_distance = with_end(
        "1:00@6:00 + 0:40@4:00 + 1:00@6:00",
        1,
        StepEnd::Distance(Distance::from_metres(0)),
    );
    let mut e = led_workout(&zero_distance);
    tick(&mut e, Duration::from_millis(59_999));
    assert_eq!(e.desired().speed, kmh(1000));
}

#[test]
fn zero_length_current_step_passes_without_a_lead() {
    let w = with_end("1:00@6:00 + 0:40@4:00", 0, StepEnd::Time(Duration::ZERO));
    let e = led_workout(&w);
    assert_eq!(e.snapshot().current.map(|s| s.index), Some(1));
    assert_eq!(e.desired().speed, kmh(1500));
    assert_eq!(e.snapshot().lead_speed, None);
}

#[test]
fn longest_step_and_longest_tick_do_not_overflow_the_lead() {
    let w = with_end("1:00@6:00 + 0:40@4:00", 0, StepEnd::Time(Duration::MAX));
    let mut e = led_workout(&w);
    tick(&mut e, Duration::MAX - 6 * SEC);
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, SEC);
    assert_eq!(e.desired().speed, kmh(1500));
    // One tick over everything that is left: both steps end, nothing is desired.
    tick(&mut e, Duration::MAX);
    assert_eq!(e.phase(), Phase::Finished(FinishReason::Completed));
    assert_eq!(e.desired(), Desired::default());
}

#[test]
fn rate_change_during_a_lead_keeps_the_lead() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    assert_eq!(e.desired().speed, kmh(1500));
    // Faster: the ramp would now need under 2 s, but the belt is not slowed down again.
    e.set_ramp_lead(Some(lead(300)));
    assert_eq!(e.desired().speed, kmh(1500));
    tick(&mut e, SEC);
    assert_eq!(e.desired().speed, kmh(1500));
    // Slower: still led; the belt arrives late.
    e.set_ramp_lead(Some(lead(20)));
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn rate_change_before_a_lead_moves_its_start() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, 40 * SEC);
    // 5.00 km/h at 0.50 km/h per second: 10 s instead of 5.
    e.set_ramp_lead(Some(lead(50)));
    tick(&mut e, Duration::from_secs(10) - MS);
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, MS);
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn switching_the_lead_off_ends_one_under_way_and_on_again_restarts_it() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    e.set_ramp_lead(None);
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, SEC);
    assert_eq!(e.desired().speed, kmh(1000));
    e.set_ramp_lead(Some(lead(100)));
    // Starts again at the next tick, not by the setter itself.
    assert_eq!(e.desired().speed, kmh(1000));
    tick(&mut e, SEC);
    assert_eq!(e.desired().speed, kmh(1500));
}

#[test]
fn next_step_is_announced_when_a_lead_starts_before_the_usual_announcement() {
    // 5.00 km/h at 0.20 km/h per second: 25 s, well before the 10 s announcement.
    let mut e = led("1:00@6:00 + 0:40@4:00");
    e.set_ramp_lead(Some(lead(20)));
    assert!(tick(&mut e, Duration::from_secs(35) - MS).is_empty());
    let events = tick(&mut e, MS);
    assert!(matches!(
        events.as_slice(),
        [Event::NextStep(Some(info))] if info.index == 1
    ));
    assert_eq!(e.desired().speed, kmh(1500));
    // Announced once: at 10 s left nothing more, then the countdown as usual.
    assert!(tick(&mut e, 15 * SEC).is_empty());
    assert_eq!(tick(&mut e, 7 * SEC), vec![Event::Countdown(3)]);
}

#[test]
fn today_offset_change_during_a_lead_moves_the_led_speed_with_the_step() {
    let mut e = led("1:00@6:00 + 0:40@4:00");
    tick(&mut e, Duration::from_secs(56));
    // 4:00 + 0:20 = 4:20 /km is 13.8 km/h; the lead asks for what the step will ask for.
    e.set_today_offset(TodayOffset::from_secs_per_km(20));
    assert_eq!(e.desired().speed, kmh(1380));
    tick(&mut e, 4 * SEC);
    assert_eq!(e.desired().speed, kmh(1380));
}

#[test]
fn lead_follows_the_plan_across_repeat_rounds_and_skips_the_dropped_recovery() {
    // Recover 10.0, work 15.0, cool-down 12.0: each work step is led, nothing else is.
    let mut e = led("2x(0:40@4:00 + 1:00@6:00) + 1:00@5:00");
    let mut led_at = Vec::new();
    for second in 1..=200_u32 {
        tick(&mut e, SEC);
        if let Some(speed) = e.snapshot().lead_speed {
            led_at.push((second, speed.centi_kmh()));
        }
    }
    // Round 1 recovery (40..100 s) leads into round 2 work from 95 s. The last recovery is
    // dropped, so the last work step is followed by the slower cool-down: not led.
    let expected: Vec<(u32, u16)> = (95..100).map(|second| (second, 1500)).collect();
    assert_eq!(led_at, expected);
}

/// One second at a reported belt speed.
fn at_speed(e: &mut Engine, centi: u16) -> Vec<Event> {
    e.tick(TickInput {
        elapsed: SEC,
        total_distance: None,
        speed: Some(Speed::from_centi_kmh(centi)),
    })
}

#[test]
fn a_step_without_a_target_slows_to_the_walking_speed_and_the_next_one_takes_over() {
    let mut e = started("0:02@16kmh + 1:00@none + 1:00@10kmh");
    at_speed(&mut e, 1600);
    at_speed(&mut e, 1600);
    assert_eq!(e.desired().speed, Some(Speed::from_centi_kmh(300)));
    // The belt slows down, then the runner picks a speed: the step asks for nothing else.
    at_speed(&mut e, 900);
    at_speed(&mut e, 550);
    assert_eq!(e.desired().speed, Some(Speed::from_centi_kmh(300)));
    e.skip().expect("running");
    assert_eq!(e.desired().speed, Some(Speed::from_centi_kmh(1000)));
}

#[test]
fn a_step_without_a_target_never_speeds_the_belt_up() {
    // Measured speed at the step's start, and what the step asks for.
    for (belt, asked) in [
        (100, 100),
        (279, 279),
        (280, 300), // as good as the walking speed
        (300, 300),
        (301, 300),
        (u16::MAX, 300),
        (0, 300), // the belt stands: nothing to go by
    ] {
        let mut e = started("0:02@2kmh + 1:00@none");
        at_speed(&mut e, belt);
        at_speed(&mut e, belt);
        assert_eq!(
            e.desired().speed,
            Some(Speed::from_centi_kmh(asked)),
            "{belt}"
        );
        assert_eq!(e.planned().speed, e.desired().speed, "back to plan");
    }
    // The first step of a run starts from the machine's lowest speed.
    let mut e = engine_for(&workout("1:00@none"));
    at_speed(&mut e, 100);
    e.start().expect("ready");
    assert_eq!(e.desired().speed, Some(Speed::from_centi_kmh(300)));
}

#[test]
fn a_step_without_a_target_is_never_led_and_is_left_from_the_belts_speed() {
    let mut e = led("0:03@1kmh + 0:20@none + 1:00@8kmh");
    for _ in 0..2 {
        at_speed(&mut e, 100);
        assert_eq!(e.snapshot().lead_speed, None);
    }
    at_speed(&mut e, 100);
    // The runner chose 6 km/h: 2 km/h to go take 2 s, not the 5 s from the walking speed.
    for _ in 0..17 {
        at_speed(&mut e, 600);
        assert_eq!(e.snapshot().lead_speed, None);
    }
    at_speed(&mut e, 600);
    assert_eq!(e.snapshot().lead_speed, Some(Speed::from_centi_kmh(800)));
    // Faster than the next step: nothing is led.
    let mut e = led("0:20@none + 1:00@8kmh");
    for _ in 0..19 {
        at_speed(&mut e, 900);
        assert_eq!(e.snapshot().lead_speed, None);
    }
}

/// A started engine on 1 km: 500 m up at 4 %, then 500 m down at 2 %; then a minute's walk.
fn on_a_hill(own: Option<i16>) -> Engine {
    let track: Vec<_> = (0..=100_i32)
        .map(|i| crate::workout::route::TrackPoint {
            lat: 47.0 + f64::from(i * 10) / 111_195.08,
            lon: 8.0,
            height: Some(f64::from(if i <= 50 { i * 4 } else { 200 - (i - 50) * 2 }) / 10.0),
            gap: false,
            time_ms: None,
        })
        .collect();
    let route = crate::workout::route::Route::from_track(&track).expect("a route");
    let mut step = Step::on_route(route);
    step.incline = own.map(Incline::from_deci_percent);
    let mut w = workout("1:00@10:00");
    w.blocks.insert(0, Block::Step(step));
    let mut e = engine_for(&w);
    e.start().expect("ready");
    tick_at(&mut e, SEC, 0);
    e
}

fn deck(e: &Engine) -> Option<i16> {
    e.desired().incline.map(Incline::deci_percent)
}

#[test]
fn a_step_on_a_route_follows_its_hills_without_a_step_change() {
    let mut e = on_a_hill(None);
    tick_at(&mut e, SEC, 250);
    assert_eq!(deck(&e), Some(40), "on the climb");
    assert_eq!(e.desired().speed, None, "the pace is the runner's");
    let events = tick_at(&mut e, SEC, 800);
    assert_eq!(deck(&e), Some(-20));
    assert_eq!(e.snapshot().step_distance, Distance::from_metres(800));
    assert!(
        !events.iter().any(|ev| matches!(ev, Event::StepStarted(_))),
        "{events:?}"
    );
    // The end of the route ends the step.
    tick_at(&mut e, SEC, 1000);
    assert_eq!(e.snapshot().current.map(|c| c.index), Some(1));
    assert_eq!(e.snapshot().step_distance, Distance::from_metres(0));
}

#[test]
fn the_steps_own_incline_beats_the_hills() {
    let mut e = on_a_hill(Some(15));
    assert_eq!(deck(&e), Some(15));
    tick_at(&mut e, SEC, 800);
    assert_eq!(deck(&e), Some(15));
}

#[test]
fn an_incline_set_by_hand_outlasts_the_next_hill_until_the_runner_takes_it_back() {
    let mut e = on_a_hill(None);
    e.console_override(ConsoleChange::Incline).expect("running");
    e.console_override(ConsoleChange::Speed).expect("running");
    tick_at(&mut e, SEC, 800);
    assert_eq!(deck(&e), None, "the hill asks for nothing");
    e.incline_to_plan().expect("running");
    assert_eq!(deck(&e), Some(-20));
    assert!(e.snapshot().speed_overridden, "the speed stays as it was");
}

#[test]
fn a_route_without_its_map_is_one_step_per_slope() {
    let e = on_a_hill(None);
    let step = e.current_step().expect("on the route").clone();
    let steps = step.by_slopes();
    assert!(steps.len() >= 2, "{steps:?}");
    assert!(steps.iter().all(|s| s.route.is_none()));
    let metres: u32 = steps
        .iter()
        .map(|s| match s.end {
            StepEnd::Distance(d) => d.metres(),
            _ => 0,
        })
        .sum();
    assert_eq!(metres, 1000, "as long as the route");
    let inclines = |s: Option<&Step>| s.and_then(|s| s.incline).map(Incline::deci_percent);
    // The slopes are smoothed, so the climb starts and ends gently.
    let deck: Vec<_> = steps.iter().map(|s| inclines(Some(s))).collect();
    assert!(
        deck.contains(&Some(40)) && deck.contains(&Some(-20)),
        "{deck:?}"
    );
    // One with an incline of its own, and one that ends by time, stay one step.
    let own = Step {
        incline: Some(Incline::from_deci_percent(15)),
        ..step.clone()
    };
    assert_eq!(own.by_slopes().len(), 1);
    let timed = Step {
        end: StepEnd::Time(SEC),
        ..step
    };
    assert_eq!(timed.by_slopes().len(), 1);
}
