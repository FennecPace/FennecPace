#![expect(clippy::expect_used, reason = "test setup with known-good input")]

use super::*;
use crate::control::targets::RampRate;
use crate::workout::engine::{Engine, EngineConfig, RampLead, TickInput};
use crate::workout::model::{Workout, WorkoutId};
use crate::workout::quick::QuickEntry;
use crate::workout::target::{PaceTable, TodayOffset};

const TICK: Duration = Duration::from_millis(100);

fn kmh(centi: u16) -> Speed {
    Speed::from_centi_kmh(centi)
}

fn workout(text: &str) -> Workout {
    Workout {
        id: WorkoutId::from_u128(1),
        name: String::new(),
        blocks: text.parse::<QuickEntry>().expect("valid shorthand").blocks,
    }
}

/// An engine, a tracker and the facts the app would feed them, on a virtual clock.
struct Rig {
    engine: Engine,
    cues: CueTracker,
    settings: CueSettings,
    measured: Option<Speed>,
    active: bool,
    warning: bool,
    increment: Speed,
    /// Time since start, for the log.
    now: Duration,
}

impl Rig {
    fn with_config(text: &str, config: EngineConfig) -> Self {
        let engine = Engine::new(&workout(text), PaceTable::new(), config, TodayOffset::NONE)
            .expect("workout has steps");
        Self {
            engine,
            cues: CueTracker::new(),
            settings: CueSettings::default(),
            measured: Some(kmh(0)),
            active: true,
            warning: false,
            increment: kmh(10),
            now: Duration::ZERO,
        }
    }

    /// Started; the first step's cue is consumed.
    fn started(text: &str) -> Self {
        let mut rig = Self::with_config(text, EngineConfig::default());
        let first = rig.command(Engine::start);
        assert_eq!(first, Some(Cue::StepStart));
        rig
    }

    fn input(&self, elapsed: Duration) -> CueInput {
        CueInput {
            elapsed,
            workout: Some(self.engine.snapshot()),
            goal_speed: self.engine.desired().speed,
            measured_speed: self.measured,
            speed_increment: self.increment,
            active: self.active,
            warning: self.warning,
            settings: self.settings,
        }
    }

    /// One engine command, then an update without time.
    fn command(
        &mut self,
        f: impl FnOnce(&mut Engine) -> Result<Vec<Event>, crate::workout::engine::CommandError>,
    ) -> Option<Cue> {
        let events = f(&mut self.engine).expect("command applies");
        self.cues.engine_events(&events);
        self.cues.update(&self.input(Duration::ZERO))
    }

    /// An update without time and without engine events.
    fn update(&mut self) -> Option<Cue> {
        self.cues.update(&self.input(Duration::ZERO))
    }

    fn tick(&mut self, elapsed: Duration) -> Option<Cue> {
        let events = self.engine.tick(TickInput {
            elapsed,
            total_distance: None,
            speed: self.measured,
        });
        self.now += elapsed;
        self.cues.engine_events(&events);
        self.cues.update(&self.input(elapsed))
    }

    /// Ticks of 100 ms for `total`; every cue with the time it sounded at.
    fn run(&mut self, total: Duration) -> Vec<(Duration, Cue)> {
        let mut out = Vec::new();
        let end = self.now + total;
        while self.now < end {
            if let Some(cue) = self.tick(TICK) {
                out.push((self.now, cue));
            }
        }
        out
    }

    fn countdown(&self) -> Option<u8> {
        self.cues.display().countdown
    }
}

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

const UP: &str = "0:10@8kmh + 0:10@12kmh + 0:10@10kmh";

// --- countdown and step start -------------------------------------------------------------

#[test]
fn countdown_3_2_1_and_step_start_before_a_faster_step() {
    let mut rig = Rig::started(UP);
    let cues = rig.run(Duration::from_secs(10));
    assert_eq!(
        cues,
        vec![
            (ms(7000), Cue::Countdown(3)),
            (ms(8000), Cue::Countdown(2)),
            (ms(9000), Cue::Countdown(1)),
            (ms(10_000), Cue::StepStart),
        ]
    );
    assert_eq!(rig.countdown(), None, "cleared at the boundary");
}

#[test]
fn the_countdown_shows_its_second_until_the_next() {
    let mut rig = Rig::started(UP);
    rig.run(ms(7000));
    assert_eq!(rig.countdown(), Some(3));
    rig.run(ms(900));
    assert_eq!(rig.countdown(), Some(3));
    rig.run(ms(100));
    assert_eq!(rig.countdown(), Some(2));
}

#[test]
fn before_a_faster_step_the_countdown_ignores_every_switch() {
    let mut rig = Rig::with_config(UP, EngineConfig::default());
    rig.settings = CueSettings {
        sounds: false,
        countdown_beeps: false,
        lap_sound: false,
    };
    // The first step starts from a standing belt: faster, so it sounds too.
    assert_eq!(rig.command(Engine::start), Some(Cue::StepStart));
    let cues: Vec<Cue> = rig
        .run(Duration::from_secs(10))
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    assert_eq!(
        cues,
        [
            Cue::Countdown(3),
            Cue::Countdown(2),
            Cue::Countdown(1),
            Cue::StepStart
        ]
    );
}

#[test]
fn before_a_slower_step_the_countdown_follows_the_switches() {
    for (settings, sounds) in [
        (CueSettings::default(), true),
        (
            CueSettings {
                countdown_beeps: false,
                ..CueSettings::default()
            },
            false,
        ),
        (
            CueSettings {
                sounds: false,
                ..CueSettings::default()
            },
            false,
        ),
    ] {
        let mut rig = Rig::started(UP);
        rig.settings = settings;
        rig.run(Duration::from_secs(10));
        // Second step 12 km/h, third 10 km/h: slower.
        let cues = rig.run(Duration::from_secs(10));
        assert_eq!(!cues.is_empty(), sounds, "{settings:?}: {cues:?}");
        // On screen regardless.
        let mut rig = Rig::started(UP);
        rig.settings = settings;
        rig.run(ms(17_000));
        assert_eq!(rig.countdown(), Some(3), "{settings:?}");
    }
}

#[test]
fn a_step_at_the_same_speed_is_not_faster() {
    let mut rig = Rig::started("0:10@8kmh + 0:10@8kmh");
    rig.settings.countdown_beeps = false;
    assert!(rig.run(Duration::from_secs(10)).is_empty());
}

#[test]
fn a_keep_step_is_compared_with_the_measured_speed() {
    let mut rig = Rig::started("0:10@keep + 0:10@9kmh");
    rig.settings.countdown_beeps = false;
    rig.measured = Some(kmh(850));
    let cues = rig.run(Duration::from_secs(10));
    assert_eq!(cues.len(), 4, "9 km/h is above the measured 8.5: {cues:?}");
    let mut rig = Rig::started("0:10@keep + 0:10@9kmh");
    rig.settings.countdown_beeps = false;
    rig.measured = Some(kmh(900));
    assert!(rig.run(Duration::from_secs(10)).is_empty());
}

#[test]
fn skip_during_the_countdown_starts_the_step_with_its_cue() {
    let mut rig = Rig::started(UP);
    rig.run(ms(8500));
    assert_eq!(rig.countdown(), Some(2));
    assert_eq!(rig.command(Engine::skip), Some(Cue::StepStart));
    assert_eq!(rig.countdown(), None);
}

#[test]
fn pause_cancels_the_countdown_and_resume_restarts_it() {
    let mut rig = Rig::started(UP);
    rig.run(ms(8500));
    assert_eq!(rig.countdown(), Some(2));
    assert_eq!(rig.command(Engine::pause), None);
    assert_eq!(rig.countdown(), None);
    // Held time does not count down.
    rig.active = false;
    assert!(rig.run(Duration::from_secs(5)).is_empty());
    rig.active = true;
    assert_eq!(rig.command(Engine::resume), Some(Cue::Countdown(2)));
    assert_eq!(rig.countdown(), Some(2));
    let cues = rig.run(ms(1500));
    assert_eq!(
        cues.iter().map(|&(_, c)| c).collect::<Vec<_>>(),
        [Cue::Countdown(1), Cue::StepStart]
    );
}

#[test]
fn pause_before_the_countdown_restarts_nothing() {
    let mut rig = Rig::started(UP);
    rig.run(ms(5000));
    assert_eq!(rig.command(Engine::pause), None);
    assert_eq!(rig.command(Engine::resume), None);
    assert_eq!(rig.countdown(), None);
}

#[test]
fn extend_while_paused_drops_the_held_countdown() {
    let mut rig = Rig::started(UP);
    rig.run(ms(8500));
    rig.command(Engine::pause);
    rig.engine.extend_step().expect("time step");
    assert_eq!(rig.command(Engine::resume), None);
    assert_eq!(rig.countdown(), None);
}

#[test]
fn extend_during_the_countdown_takes_it_off_and_counts_down_again_later() {
    let mut rig = Rig::started(UP);
    rig.run(ms(8500));
    assert_eq!(rig.countdown(), Some(2));
    rig.engine.extend_step().expect("time step");
    assert_eq!(rig.update(), None);
    assert_eq!(rig.countdown(), None);
    // 1.5 s were left, now 31.5 s: the countdown starts again at 3 s before the new end.
    let cues = rig.run(ms(31_500));
    assert_eq!(
        cues,
        vec![
            (ms(37_000), Cue::Countdown(3)),
            (ms(38_000), Cue::Countdown(2)),
            (ms(39_000), Cue::Countdown(1)),
            (ms(40_000), Cue::StepStart),
        ]
    );
}

#[test]
fn a_step_shorter_than_3_s_starts_with_its_step_cue_and_counts_the_rest() {
    let mut rig = Rig::started("0:10@8kmh + 0:02@12kmh + 0:10@14kmh");
    rig.run(Duration::from_secs(9));
    // At the boundary: StepStart wins over the step's own first countdown second.
    assert_eq!(rig.tick(Duration::from_secs(1)), Some(Cue::StepStart));
    assert_eq!(
        rig.countdown(),
        Some(2),
        "shown even though it did not sound"
    );
    let cues = rig.run(Duration::from_secs(2));
    assert_eq!(
        cues,
        vec![
            (ms(11_000), Cue::Countdown(1)),
            (ms(12_000), Cue::StepStart)
        ]
    );
}

#[test]
fn an_open_step_has_no_countdown_and_skip_starts_the_next_with_its_cue() {
    let mut rig = Rig::started("0:10@8kmh + open@12kmh + 0:10@14kmh");
    rig.run(Duration::from_secs(10));
    assert!(rig.run(Duration::from_secs(60)).is_empty());
    assert_eq!(rig.countdown(), None);
    assert_eq!(rig.command(Engine::skip), Some(Cue::StepStart));
}

#[test]
fn a_time_jump_gives_only_the_lowest_second_reached() {
    let mut rig = Rig::started(UP);
    rig.run(Duration::from_secs(6));
    assert_eq!(rig.tick(ms(3500)), Some(Cue::Countdown(1)));
    assert_eq!(rig.countdown(), Some(1));
}

#[test]
fn a_time_jump_over_the_boundary_gives_only_the_step_start() {
    let mut rig = Rig::started(UP);
    rig.run(Duration::from_secs(6));
    assert_eq!(rig.tick(Duration::from_secs(5)), Some(Cue::StepStart));
    assert_eq!(rig.countdown(), None);
}

#[test]
fn a_time_jump_over_several_steps_gives_one_step_start() {
    let mut rig = Rig::started("0:10@8kmh + 0:01@9kmh + 0:01@10kmh + 0:30@11kmh");
    assert_eq!(rig.tick(Duration::from_secs(13)), Some(Cue::StepStart));
    assert_eq!(rig.update(), None);
}

#[test]
fn the_end_of_the_workout_sounds_once_and_follows_the_switch() {
    let mut rig = Rig::started("0:10@8kmh");
    let cues = rig.run(Duration::from_secs(10));
    assert_eq!(cues.last(), Some(&(ms(10_000), Cue::WorkoutDone)));
    assert_eq!(rig.countdown(), None);

    let mut rig = Rig::started("0:10@8kmh");
    rig.settings.sounds = false;
    let cues = rig.run(Duration::from_secs(10));
    assert!(!cues.iter().any(|&(_, c)| c == Cue::WorkoutDone));
}

#[test]
fn stop_during_the_countdown_clears_it_silently() {
    let mut rig = Rig::started(UP);
    rig.run(ms(8500));
    assert_eq!(rig.command(Engine::stop), None);
    assert_eq!(rig.countdown(), None);
}

// --- warnings and the link ---------------------------------------------------------------

#[test]
fn a_warning_sounds_once_when_it_appears_and_ignores_the_switches() {
    let mut rig = Rig::started(UP);
    rig.settings.sounds = false;
    rig.warning = true;
    assert_eq!(rig.update(), Some(Cue::Warning));
    assert_eq!(rig.update(), None);
    rig.warning = false;
    assert_eq!(rig.update(), None);
    rig.warning = true;
    assert_eq!(rig.update(), Some(Cue::Warning));
}

#[test]
fn link_lost_during_the_countdown_warns_holds_it_and_restarts_it_after_the_reconnect() {
    let mut rig = Rig::started(UP);
    rig.run(ms(8500));
    // The app holds the engine while the link is down.
    rig.warning = true;
    rig.active = false;
    assert_eq!(rig.command(Engine::pause), Some(Cue::Warning));
    assert_eq!(rig.countdown(), None);
    assert!(rig.run(Duration::from_secs(20)).is_empty());
    rig.warning = false;
    rig.active = true;
    assert_eq!(rig.command(Engine::resume), Some(Cue::Countdown(2)));
}

// --- priority ----------------------------------------------------------------------------

#[test]
fn warning_beats_the_countdown_in_the_same_update() {
    let mut rig = Rig::started(UP);
    rig.run(ms(6900));
    rig.warning = true;
    assert_eq!(rig.tick(TICK), Some(Cue::Warning));
    assert_eq!(rig.countdown(), Some(3), "the second still shows");
}

#[test]
fn the_countdown_beats_at_speed_and_at_speed_beats_a_lap() {
    let mut rig = Rig::started(UP);
    rig.run(ms(6900));
    // The belt reaches the first step's 8 km/h in the same tick as the countdown starts.
    rig.measured = Some(kmh(800));
    rig.cues.lap();
    assert_eq!(rig.tick(TICK), Some(Cue::Countdown(3)));
    let mut cues = CueTracker::new();
    cues.update(&free(1000, 800, 10));
    cues.lap();
    assert_eq!(cues.update(&free(1000, 1000, 10)), Some(Cue::AtSpeed));
}

#[test]
fn a_muted_cue_does_not_block_a_lower_audible_one() {
    let mut rig = Rig::started(UP);
    rig.run(Duration::from_secs(10));
    rig.settings.countdown_beeps = false;
    rig.run(ms(6900));
    rig.cues.lap();
    // Countdown 3 before the slower third step is muted; the lap sounds.
    assert_eq!(rig.tick(TICK), Some(Cue::Lap));
    assert_eq!(rig.countdown(), Some(3));
}

#[test]
fn priorities_are_ordered() {
    let order = [
        Cue::Warning,
        Cue::StepStart,
        Cue::SpeedingUp,
        Cue::Countdown(1),
        Cue::AtSpeed,
        Cue::Lap,
    ];
    for pair in order.windows(2) {
        assert!(pair[0].priority() > pair[1].priority(), "{pair:?}");
    }
    assert_eq!(Cue::WorkoutDone.priority(), Cue::StepStart.priority());
}

// --- laps --------------------------------------------------------------------------------

#[test]
fn laps_sound_once_per_update_and_follow_the_switches() {
    let mut cues = CueTracker::new();
    let input = CueInput::default();
    assert_eq!(cues.update(&input), None);
    cues.lap();
    cues.lap();
    let on = CueInput {
        settings: CueSettings::default(),
        ..input
    };
    assert_eq!(cues.update(&on), Some(Cue::Lap));
    assert_eq!(cues.update(&on), None);
    for settings in [
        CueSettings {
            lap_sound: false,
            ..CueSettings::default()
        },
        CueSettings {
            sounds: false,
            ..CueSettings::default()
        },
    ] {
        cues.lap();
        assert_eq!(
            cues.update(&CueInput { settings, ..input }),
            None,
            "{settings:?}"
        );
    }
}

// --- at speed ----------------------------------------------------------------------------

/// A free run: no engine.
fn free(goal: u16, measured: u16, increment: u16) -> CueInput {
    CueInput {
        elapsed: TICK,
        workout: None,
        goal_speed: Some(kmh(goal)),
        measured_speed: Some(kmh(measured)),
        speed_increment: kmh(increment),
        active: true,
        warning: false,
        settings: CueSettings::default(),
    }
}

#[test]
fn at_speed_after_a_rise_of_1_kmh_when_within_one_increment() {
    let mut cues = CueTracker::new();
    assert_eq!(cues.update(&free(1000, 900, 10)), None);
    assert_eq!(cues.update(&free(1000, 989, 10)), None, "0.11 short");
    assert_eq!(cues.update(&free(1000, 990, 10)), Some(Cue::AtSpeed));
    assert_eq!(cues.display().speed_note, SpeedNote::AtSpeed);
    assert_eq!(cues.update(&free(1000, 1000, 10)), None, "once per rise");
}

#[test]
fn a_rise_below_1_kmh_gets_no_at_speed() {
    let mut cues = CueTracker::new();
    assert_eq!(cues.update(&free(999, 900, 10)), None);
    assert_eq!(cues.update(&free(999, 999, 10)), None);
}

#[test]
fn the_tolerance_is_one_machine_increment_and_at_least_0_1() {
    let mut cues = CueTracker::new();
    cues.update(&free(1000, 800, 50));
    assert_eq!(cues.update(&free(1000, 949, 50)), None);
    assert_eq!(cues.update(&free(1000, 950, 50)), Some(Cue::AtSpeed));
    // A grid finer than 0.1 still allows 0.1.
    let mut cues = CueTracker::new();
    cues.update(&free(1000, 800, 1));
    assert_eq!(cues.update(&free(1000, 990, 1)), Some(Cue::AtSpeed));
    // Zero increment counts as the 0.1 minimum too.
    let mut cues = CueTracker::new();
    cues.update(&free(1000, 800, 0));
    assert_eq!(cues.update(&free(1000, 990, 0)), Some(Cue::AtSpeed));
}

#[test]
fn no_at_speed_on_the_way_down() {
    let mut cues = CueTracker::new();
    assert_eq!(cues.update(&free(600, 1000, 10)), None);
    assert_eq!(cues.update(&free(600, 600, 10)), None);
}

#[test]
fn a_new_goal_rearms_or_drops_at_speed() {
    let mut cues = CueTracker::new();
    cues.update(&free(1000, 800, 10));
    // A higher goal while rising: the new one counts.
    cues.update(&free(1200, 900, 10));
    assert_eq!(cues.update(&free(1200, 1000, 10)), None);
    assert_eq!(cues.update(&free(1200, 1200, 10)), Some(Cue::AtSpeed));
    // A goal cut back below the 1 km/h rise drops it.
    let mut cues = CueTracker::new();
    cues.update(&free(1000, 800, 10));
    cues.update(&free(850, 800, 10));
    assert_eq!(cues.update(&free(850, 850, 10)), None);
}

#[test]
fn holding_the_run_disarms_at_speed() {
    let mut cues = CueTracker::new();
    cues.update(&free(1000, 800, 10));
    let held = CueInput {
        active: false,
        ..free(1000, 1000, 10)
    };
    assert_eq!(cues.update(&held), None);
    // Back with the belt at the goal: no rise, no cue.
    assert_eq!(cues.update(&free(1000, 1000, 10)), None);
}

#[test]
fn at_speed_shows_for_3_s_on_fed_time() {
    let mut cues = CueTracker::new();
    cues.update(&free(1000, 800, 10));
    cues.update(&free(1000, 1000, 10));
    let later = |elapsed| CueInput {
        elapsed,
        ..free(1000, 1000, 10)
    };
    cues.update(&later(ms(2900)));
    assert_eq!(cues.display().speed_note, SpeedNote::AtSpeed);
    cues.update(&later(ms(100)));
    assert_eq!(cues.display().speed_note, SpeedNote::None);
}

#[test]
fn at_speed_is_optional() {
    let mut cues = CueTracker::new();
    let quiet = |goal, measured| CueInput {
        settings: CueSettings {
            sounds: false,
            ..CueSettings::default()
        },
        ..free(goal, measured, 10)
    };
    cues.update(&quiet(1000, 800));
    assert_eq!(cues.update(&quiet(1000, 1000)), None);
    assert_eq!(cues.display().speed_note, SpeedNote::AtSpeed, "still shown");
}

// --- ramp lead ---------------------------------------------------------------------------

fn lead_rig() -> Rig {
    let config = EngineConfig {
        ramp_lead: Some(RampLead::new(RampRate::from_centi_kmh_per_s(100))),
        ..EngineConfig::default()
    };
    let mut rig = Rig::with_config("0:30@8kmh + 0:30@12kmh", config);
    rig.measured = Some(kmh(800));
    rig.command(Engine::start);
    rig
}

#[test]
fn the_lead_start_sounds_speeding_up_whatever_the_switches() {
    let mut rig = lead_rig();
    rig.settings = CueSettings {
        sounds: false,
        countdown_beeps: false,
        lap_sound: false,
    };
    let mut first = None;
    while first.is_none() && rig.now < Duration::from_secs(30) {
        first = rig.tick(TICK).map(|c| (rig.now, c));
    }
    let (at, cue) = first.expect("a cue before the boundary");
    assert_eq!(cue, Cue::SpeedingUp);
    assert!(
        at > Duration::from_secs(20) && at < Duration::from_secs(27),
        "{at:?}"
    );
    assert!(rig.engine.snapshot().lead_speed.is_some());
    assert_eq!(rig.cues.display().speed_note, SpeedNote::SpeedingUp);
}

#[test]
fn the_lead_ends_with_at_speed_when_the_belt_gets_there() {
    let mut rig = lead_rig();
    while rig.engine.snapshot().lead_speed.is_none() {
        rig.tick(TICK);
    }
    rig.measured = Some(kmh(1100));
    assert_eq!(rig.tick(TICK), None);
    assert_eq!(rig.cues.display().speed_note, SpeedNote::SpeedingUp);
    rig.measured = Some(kmh(1195));
    assert_eq!(rig.tick(TICK), Some(Cue::AtSpeed));
    assert_eq!(rig.cues.display().speed_note, SpeedNote::AtSpeed);
    // The countdown and the step start follow as usual, mandatory (faster step).
    rig.settings.sounds = false;
    let cues: Vec<Cue> = rig
        .run(Duration::from_secs(10))
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    assert_eq!(
        cues,
        [
            Cue::Countdown(3),
            Cue::Countdown(2),
            Cue::Countdown(1),
            Cue::StepStart
        ]
    );
    assert_eq!(rig.cues.display().speed_note, SpeedNote::None);
}

// --- the module stays a listener ------------------------------------------------------------

#[test]
fn tripwire_cues_cannot_reach_the_belt() {
    let source = include_str!("../cues.rs");
    let code = source.split("#[cfg(test)]").next().unwrap_or("");
    for word in [
        "control::",
        "safety::",
        "Intent",
        "Request",
        "set_ramp_lead",
        "cancel_lead",
        "extend_step",
        ".skip(",
        ".pause(",
        ".resume(",
        "&mut Engine",
    ] {
        assert!(!code.contains(word), "cues.rs names {word}");
    }
}

// --- mandatory flag ------------------------------------------------------------------------

/// Ticks of 100 ms for `total`; every sounded cue with its mandatory flag.
fn sounded(rig: &mut Rig, total: Duration) -> Vec<Sounded> {
    let mut out = Vec::new();
    let end = rig.now + total;
    while rig.now < end {
        let events = rig.engine.tick(TickInput {
            elapsed: TICK,
            total_distance: None,
            speed: rig.measured,
        });
        rig.now += TICK;
        rig.cues.engine_events(&events);
        if let Some(s) = rig.cues.update_sounded(&rig.input(TICK)) {
            out.push(s);
        }
    }
    out
}

#[test]
fn update_sounded_tells_which_cues_are_mandatory() {
    // 8 -> 12 km/h: faster, mandatory; 12 -> 10 km/h: slower, optional; the end: optional.
    let mut rig = Rig::started(UP);
    let all = sounded(&mut rig, Duration::from_secs(20));
    let flags: Vec<(Cue, bool)> = all.iter().map(|s| (s.cue, s.mandatory)).collect();
    assert_eq!(
        flags,
        [
            (Cue::Countdown(3), true),
            (Cue::Countdown(2), true),
            (Cue::Countdown(1), true),
            (Cue::StepStart, true),
            (Cue::Countdown(3), false),
            (Cue::Countdown(2), false),
            (Cue::Countdown(1), false),
            (Cue::StepStart, false),
        ]
    );
    let end = sounded(&mut rig, Duration::from_secs(10));
    assert_eq!(
        end.last(),
        Some(&Sounded {
            cue: Cue::WorkoutDone,
            mandatory: false
        })
    );
    rig.warning = true;
    assert_eq!(
        rig.cues.update_sounded(&rig.input(Duration::ZERO)),
        Some(Sounded {
            cue: Cue::Warning,
            mandatory: true
        })
    );
}
