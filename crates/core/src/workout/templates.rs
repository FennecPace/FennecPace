//! Built-in templates: generators that produce a normal [`Workout`], so the
//! result stays fully editable.
//!
//! Five templates: the reference workout ([`reference()`]), [`HillPyramid`], [`TimeRepeats`],
//! [`DistanceRepeats`] and [`Progression`]. Each parameterised template has a [`Default`] that
//! gives a sensible session; step kinds follow the quick-entry convention (warm-up first,
//! cool-down last, recovery last in a repeat group), so every template prints and parses back
//! through [`super::quick`] unchanged.

use std::num::NonZeroU16;
use std::time::Duration;

use super::model::{Block, Repeat, Step, StepEnd, StepKind, Target, Workout, WorkoutId};
use crate::units::{Distance, Incline, Pace, Speed};

const fn mins(m: u64) -> Duration {
    Duration::from_secs(m * 60)
}

const fn pace(secs: u16) -> Pace {
    Pace::from_secs_per_km(secs)
}

fn timed(kind: StepKind, time: Duration, target: Target) -> Block {
    Block::Step(Step::new(kind, StepEnd::Time(time), target))
}

fn repeat(count: NonZeroU16, steps: Vec<Step>) -> Block {
    Block::Repeat(Repeat {
        count,
        steps,
        skip_last_recovery: true,
    })
}

/// The reference workout: warm-up 15:00 @ 7:30 /km, 10 × (0:40 @ 5:30 + recover 3:00
/// @ 9:00), cool-down 10:00 @ 7:30. *Skip last recovery* is on, so it plans 58:40.
///
/// Paces suit an average recreational runner; the fastest step (5:30 /km, about 10.9 km/h)
/// stays below the app's default speed cap of 12.0 km/h. Before 2026-12-11 it ran warm-up and
/// cool-down at 5:30, work at 3:35 (16.7 km/h) and recovery at 6:35.
#[must_use]
pub fn reference(id: WorkoutId) -> Workout {
    let ten = NonZeroU16::new(10).unwrap_or(NonZeroU16::MIN);
    Workout {
        id,
        name: "Anaerobic intervals".to_owned(),
        blocks: vec![
            timed(StepKind::Warmup, mins(15), Target::Pace(pace(450))),
            repeat(
                ten,
                vec![
                    Step::new(
                        StepKind::Work,
                        StepEnd::Time(Duration::from_secs(40)),
                        Target::Pace(pace(330)),
                    ),
                    Step::new(
                        StepKind::Recover,
                        StepEnd::Time(mins(3)),
                        Target::Pace(pace(540)),
                    ),
                ],
            ),
            timed(StepKind::Cooldown, mins(10), Target::Pace(pace(450))),
        ],
    }
}

/// Speed and incline of one hill level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HillLevel {
    /// Belt speed.
    pub speed: Speed,
    /// Belt incline.
    pub incline: Incline,
}

impl HillLevel {
    const fn new(centi_kmh: u16, deci_percent: i16) -> Self {
        Self {
            speed: Speed::from_centi_kmh(centi_kmh),
            incline: Incline::from_deci_percent(deci_percent),
        }
    }
}

/// Hill pyramid: warm-up, the levels going up, the same levels coming down without repeating the
/// top, cool-down. Default: 5:00 at 6 km/h 1 %, 4:00 each at 7/2 %, 7.5/4 %, 7.5/6 %, 7.5/4 %,
/// 7/2 %, 7:00 at 5 km/h 0 %: 7 steps, 32:00. Before 2026-12-11 (from the mocks): warm-up
/// 8 km/h 1 %, levels 10/3 %, 11/5 %, 11/8 %, cool-down 6 km/h 0 %.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HillPyramid {
    /// Warm-up length.
    pub warmup: Duration,
    /// Warm-up speed and incline.
    pub warmup_level: HillLevel,
    /// Length of each pyramid step.
    pub step: Duration,
    /// Levels from the bottom to the top of the pyramid.
    pub levels: Vec<HillLevel>,
    /// Cool-down length.
    pub cooldown: Duration,
    /// Cool-down speed and incline.
    pub cooldown_level: HillLevel,
}

impl Default for HillPyramid {
    fn default() -> Self {
        Self {
            warmup: mins(5),
            warmup_level: HillLevel::new(600, 10),
            step: mins(4),
            levels: vec![
                HillLevel::new(700, 20),
                HillLevel::new(750, 40),
                HillLevel::new(750, 60),
            ],
            cooldown: mins(7),
            cooldown_level: HillLevel::new(500, 0),
        }
    }
}

impl HillPyramid {
    /// Builds the workout.
    #[must_use]
    pub fn workout(&self, id: WorkoutId) -> Workout {
        let level = |kind, time, l: &HillLevel| {
            Block::Step(
                Step::new(kind, StepEnd::Time(time), Target::Speed(l.speed))
                    .with_incline(l.incline),
            )
        };
        let down = self.levels.iter().rev().skip(1);
        let mut blocks = vec![level(StepKind::Warmup, self.warmup, &self.warmup_level)];
        blocks.extend(
            self.levels
                .iter()
                .chain(down)
                .map(|l| level(StepKind::Work, self.step, l)),
        );
        blocks.push(level(
            StepKind::Cooldown,
            self.cooldown,
            &self.cooldown_level,
        ));
        Workout {
            id,
            name: "Hill pyramid".to_owned(),
            blocks,
        }
    }
}

/// Time repeats: warm-up, `reps` × (work + recover), cool-down. Default:
/// `10:00@7:30 + 8x(1:00@5:30 + 1:00@8:30) + 10:00@7:30`. Before 2026-12-11:
/// `10:00@6:00 + 8x(1:00@4:00 + 1:00@6:30) + 10:00@6:00`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRepeats {
    /// Warm-up and cool-down pace.
    pub easy: Pace,
    /// Warm-up length.
    pub warmup: Duration,
    /// Number of repeats.
    pub reps: NonZeroU16,
    /// Work length.
    pub work: Duration,
    /// Work pace.
    pub work_pace: Pace,
    /// Recovery length.
    pub recover: Duration,
    /// Recovery pace.
    pub recover_pace: Pace,
    /// Cool-down length.
    pub cooldown: Duration,
}

impl Default for TimeRepeats {
    fn default() -> Self {
        Self {
            easy: pace(450),
            warmup: mins(10),
            reps: NonZeroU16::new(8).unwrap_or(NonZeroU16::MIN),
            work: mins(1),
            work_pace: pace(330),
            recover: mins(1),
            recover_pace: pace(510),
            cooldown: mins(10),
        }
    }
}

impl TimeRepeats {
    /// Builds the workout.
    #[must_use]
    pub fn workout(&self, id: WorkoutId) -> Workout {
        let easy = Target::Pace(self.easy);
        Workout {
            id,
            name: "Time repeats".to_owned(),
            blocks: vec![
                timed(StepKind::Warmup, self.warmup, easy),
                repeat(
                    self.reps,
                    vec![
                        Step::new(
                            StepKind::Work,
                            StepEnd::Time(self.work),
                            Target::Pace(self.work_pace),
                        ),
                        Step::new(
                            StepKind::Recover,
                            StepEnd::Time(self.recover),
                            Target::Pace(self.recover_pace),
                        ),
                    ],
                ),
                timed(StepKind::Cooldown, self.cooldown, easy),
            ],
        }
    }
}

/// Distance repeats (on-off): warm-up, `reps` × (work distance + recovery distance), cool-down.
/// Default: `10:00@7:30 + 5x(1km@5:45 + 400m@8:30) + 10:00@7:30`. Before 2026-12-11:
/// `10:00@6:00 + 5x(1km@4:10 + 800m@5:30) + 10:00@6:00`; the recovery is now 400 m, because
/// 800 m at a brisk walk would take almost 7 minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DistanceRepeats {
    /// Warm-up and cool-down pace.
    pub easy: Pace,
    /// Warm-up length.
    pub warmup: Duration,
    /// Number of repeats.
    pub reps: NonZeroU16,
    /// Work distance.
    pub work: Distance,
    /// Work pace.
    pub work_pace: Pace,
    /// Recovery distance.
    pub recover: Distance,
    /// Recovery pace.
    pub recover_pace: Pace,
    /// Cool-down length.
    pub cooldown: Duration,
}

impl Default for DistanceRepeats {
    fn default() -> Self {
        Self {
            easy: pace(450),
            warmup: mins(10),
            reps: NonZeroU16::new(5).unwrap_or(NonZeroU16::MIN),
            work: Distance::from_metres(1000),
            work_pace: pace(345),
            recover: Distance::from_metres(400),
            recover_pace: pace(510),
            cooldown: mins(10),
        }
    }
}

impl DistanceRepeats {
    /// Builds the workout.
    #[must_use]
    pub fn workout(&self, id: WorkoutId) -> Workout {
        let easy = Target::Pace(self.easy);
        Workout {
            id,
            name: "Distance repeats".to_owned(),
            blocks: vec![
                timed(StepKind::Warmup, self.warmup, easy),
                repeat(
                    self.reps,
                    vec![
                        Step::new(
                            StepKind::Work,
                            StepEnd::Distance(self.work),
                            Target::Pace(self.work_pace),
                        ),
                        Step::new(
                            StepKind::Recover,
                            StepEnd::Distance(self.recover),
                            Target::Pace(self.recover_pace),
                        ),
                    ],
                ),
                timed(StepKind::Cooldown, self.cooldown, easy),
            ],
        }
    }
}

/// Progression: warm-up, `stages` steps that each run `faster_by` s/km quicker than the one
/// before, cool-down. Default: 10:00 @ 7:30, 4 × 8:00 from 7:00 by 0:15 (7:00, 6:45, 6:30, 6:15),
/// 5:00 @ 8:00. Before 2026-12-11: warm-up 6:00, stages from 5:45 to 5:00, cool-down 6:15. A
/// stage pace never drops below 1 s/km.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progression {
    /// Warm-up pace.
    pub warmup_pace: Pace,
    /// Warm-up length.
    pub warmup: Duration,
    /// Number of stages.
    pub stages: NonZeroU16,
    /// Length of each stage.
    pub stage: Duration,
    /// Pace of the first stage.
    pub start_pace: Pace,
    /// How much faster each stage is, in seconds per kilometre.
    pub faster_by: u16,
    /// Cool-down pace.
    pub cooldown_pace: Pace,
    /// Cool-down length.
    pub cooldown: Duration,
}

impl Default for Progression {
    fn default() -> Self {
        Self {
            warmup_pace: pace(450),
            warmup: mins(10),
            stages: NonZeroU16::new(4).unwrap_or(NonZeroU16::MIN),
            stage: mins(8),
            start_pace: pace(420),
            faster_by: 15,
            cooldown_pace: pace(480),
            cooldown: mins(5),
        }
    }
}

impl Progression {
    /// Builds the workout.
    #[must_use]
    pub fn workout(&self, id: WorkoutId) -> Workout {
        let mut blocks = vec![timed(
            StepKind::Warmup,
            self.warmup,
            Target::Pace(self.warmup_pace),
        )];
        blocks.extend((0..self.stages.get()).map(|i| {
            let faster = u32::from(i) * u32::from(self.faster_by);
            let secs = u32::from(self.start_pace.secs_per_km())
                .saturating_sub(faster)
                .max(1);
            let stage_pace = pace(u16::try_from(secs).unwrap_or(1));
            timed(StepKind::Work, self.stage, Target::Pace(stage_pace))
        }));
        blocks.push(timed(
            StepKind::Cooldown,
            self.cooldown,
            Target::Pace(self.cooldown_pace),
        ));
        Workout {
            id,
            name: "Progression".to_owned(),
            blocks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workout::plan::Plan;
    use crate::workout::quick::QuickEntry;

    const ID: WorkoutId = WorkoutId::from_u128(42);

    fn all() -> Vec<Workout> {
        vec![
            reference(ID),
            HillPyramid::default().workout(ID),
            TimeRepeats::default().workout(ID),
            DistanceRepeats::default().workout(ID),
            Progression::default().workout(ID),
        ]
    }

    fn shorthand(w: &Workout) -> String {
        QuickEntry {
            blocks: w.blocks.clone(),
        }
        .to_string()
    }

    #[test]
    fn every_template_validates() {
        for w in all() {
            assert_eq!(w.validate(), Ok(()), "{}", w.name);
        }
    }

    #[test]
    fn every_template_round_trips_through_quick_entry() {
        for w in all() {
            let parsed: Result<QuickEntry, _> = shorthand(&w).parse();
            assert_eq!(parsed.map(|q| q.blocks), Ok(w.blocks.clone()), "{}", w.name);
        }
    }

    #[test]
    fn reference_prints_as_in_the_plan() {
        assert_eq!(
            shorthand(&reference(ID)),
            "15:00@7:30 + 10x(0:40@5:30 + 3:00@9:00) + 10:00@7:30"
        );
    }

    #[test]
    fn hill_pyramid_default_prints() {
        let w = HillPyramid::default().workout(ID);
        assert_eq!(
            shorthand(&w),
            "5:00@6kmh,1% + 4:00@7kmh,2% + 4:00@7.5kmh,4% + 4:00@7.5kmh,6% + 4:00@7.5kmh,4% \
             + 4:00@7kmh,2% + 7:00@5kmh,0%"
        );
        assert_eq!(Plan::new(&w).planned_time(), mins(32));
    }

    #[test]
    fn hill_pyramid_with_one_level_has_no_way_down() {
        let p = HillPyramid {
            levels: vec![HillLevel::new(1000, 30)],
            ..HillPyramid::default()
        };
        assert_eq!(p.workout(ID).blocks.len(), 3);
    }

    #[test]
    fn hill_pyramid_with_no_levels_is_warmup_and_cooldown() {
        let p = HillPyramid {
            levels: vec![],
            ..HillPyramid::default()
        };
        assert_eq!(p.workout(ID).blocks.len(), 2);
    }

    #[test]
    fn distance_repeats_default_prints() {
        assert_eq!(
            shorthand(&DistanceRepeats::default().workout(ID)),
            "10:00@7:30 + 5x(1km@5:45 + 400m@8:30) + 10:00@7:30"
        );
    }

    #[test]
    fn time_repeats_default_prints() {
        assert_eq!(
            shorthand(&TimeRepeats::default().workout(ID)),
            "10:00@7:30 + 8x(1:00@5:30 + 1:00@8:30) + 10:00@7:30"
        );
    }

    #[test]
    fn progression_gets_faster_each_stage() {
        assert_eq!(
            shorthand(&Progression::default().workout(ID)),
            "10:00@7:30 + 8:00@7:00 + 8:00@6:45 + 8:00@6:30 + 8:00@6:15 + 5:00@8:00"
        );
    }

    #[test]
    fn progression_pace_stops_at_one_second() {
        let p = Progression {
            start_pace: pace(20),
            faster_by: u16::MAX,
            stages: NonZeroU16::MAX,
            ..Progression::default()
        };
        let w = p.workout(ID);
        assert_eq!(w.validate(), Ok(()));
        let last_stage = w.blocks.get(usize::from(u16::MAX));
        let expected = timed(StepKind::Work, mins(8), Target::Pace(pace(1)));
        assert_eq!(last_stage, Some(&expected));
    }
}
