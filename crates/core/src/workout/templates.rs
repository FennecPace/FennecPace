//! Built-in templates: each is a normal [`Workout`], so a copy stays fully editable.
//!
//! [`library`] lists them in groups ([`TemplateGroup`]). The first is the reference workout
//! ([`reference()`]), which keeps its fixed paces; every other template takes its speeds from
//! the pace zones ([`super::zones`]): the interval zone for efforts of about a minute and
//! longer, the repetition zone for 30 seconds and shorter, the sprint zone for strides and
//! flying sprints, recovery or easy for the rests. A template therefore runs at each runner's
//! own paces. As built here the zone steps carry the speeds of the default zone table; the
//! owner of the zones writes the runner's own into them.
//!
//! The zone templates are written in the shorthand of [`super::quick`], so their step kinds
//! follow its convention (warm-up first, cool-down last, recovery last in a repeat group); a
//! single step in the recovery zone between two efforts is a recovery as well. Hill sessions
//! stay at or below 10 % incline.

use std::num::NonZeroU16;
use std::time::Duration;

use super::model::{Block, Repeat, Step, StepEnd, StepKind, Target, Workout, WorkoutId};
use super::quick::QuickEntry;
use super::zones::{ZoneKey, ZoneRef};
use crate::units::Pace;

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

/// The group a template is listed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TemplateGroup {
    /// Repeated efforts with rests.
    Intervals,
    /// Sustained running at tempo or threshold.
    Tempo,
    /// Sessions on an incline.
    Hills,
    /// Very short, fast efforts.
    Sprints,
    /// Efforts of changing length inside a run.
    Fartlek,
    /// Easy running.
    Easy,
    /// Long runs.
    LongRun,
}

impl TemplateGroup {
    /// Every group, in the order of the list.
    pub const ALL: [Self; 7] = [
        Self::Intervals,
        Self::Tempo,
        Self::Hills,
        Self::Sprints,
        Self::Fartlek,
        Self::Easy,
        Self::LongRun,
    ];

    /// The group's heading.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Intervals => "Intervals",
            Self::Tempo => "Tempo",
            Self::Hills => "Hills",
            Self::Sprints => "Sprints",
            Self::Fartlek => "Fartlek",
            Self::Easy => "Easy",
            Self::LongRun => "Long run",
        }
    }
}

/// One built-in template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// Stable key of the template. Never changes.
    pub key: &'static str,
    /// The group it is listed under.
    pub group: TemplateGroup,
    /// The session in one line.
    pub description: &'static str,
    /// The workout. Its id is the template's position in [`library`], from 1.
    pub workout: Workout,
}

/// Key, group, name, description and shorthand of every zone template, in list order.
const ZONE_TEMPLATES: [(&str, TemplateGroup, &str, &str, &str); 21] = [
    (
        "five-by-one-km",
        TemplateGroup::Intervals,
        "5 × 1 km",
        "Five 1 km efforts with 400 m of recovery between.",
        "10:00@easy + 5x(1km@interval + 400m@recovery) + 10:00@easy",
    ),
    (
        "one-km-on-off",
        TemplateGroup::Intervals,
        "1 km on / 1 km off",
        "Alternating kilometres: one at threshold, one steady.",
        "10:00@easy + 4x(1km@threshold + 1km@steady) + 10:00@easy",
    ),
    (
        "four-hundreds",
        TemplateGroup::Intervals,
        "400 m repeats",
        "Eight 400 m efforts with 200 m of recovery between.",
        "10:00@easy + 8x(400m@interval + 200m@recovery) + 10:00@easy",
    ),
    (
        "eight-hundreds",
        TemplateGroup::Intervals,
        "800 m repeats",
        "Six 800 m efforts with 400 m of recovery between.",
        "10:00@easy + 6x(800m@interval + 400m@recovery) + 10:00@easy",
    ),
    (
        "minute-on-off",
        TemplateGroup::Intervals,
        "1 min on / 1 min off",
        "Eight hard minutes, each followed by an easy one.",
        "10:00@easy + 8x(1:00@interval + 1:00@recovery) + 10:00@easy",
    ),
    (
        "thirty-fifteen",
        TemplateGroup::Intervals,
        "30 s on / 15 s off",
        "Two sets of ten 30 s efforts with 15 s rests, 3 min between the sets.",
        "10:00@easy + 10x(0:30@repetition + 0:15@recovery) + 3:00@recovery \
         + 10x(0:30@repetition + 0:15@recovery) + 10:00@easy",
    ),
    (
        "pyramid",
        TemplateGroup::Intervals,
        "Pyramid",
        "Efforts of 1, 2, 3, 2 and 1 min with equal rests.",
        "10:00@easy + 1:00@interval + 1:00@recovery + 2:00@interval + 2:00@recovery \
         + 3:00@interval + 3:00@recovery + 2:00@interval + 2:00@recovery + 1:00@interval \
         + 10:00@easy",
    ),
    (
        "tempo-run",
        TemplateGroup::Tempo,
        "Tempo run",
        "Twenty minutes at tempo between easy running.",
        "10:00@easy + 20:00@tempo + 10:00@easy",
    ),
    (
        "cruise-intervals",
        TemplateGroup::Tempo,
        "Cruise intervals",
        "Four 6 min efforts at threshold with 1 min rests.",
        "10:00@easy + 4x(6:00@threshold + 1:00@recovery) + 10:00@easy",
    ),
    (
        "progression",
        TemplateGroup::Tempo,
        "Progression run",
        "Steady, then tempo, then threshold: 8 min each.",
        "10:00@easy + 8:00@steady + 8:00@tempo + 8:00@threshold + 5:00@easy",
    ),
    (
        "hill-pyramid",
        TemplateGroup::Hills,
        "Hill pyramid",
        "Easy running up to 6 % and back down, 4 min a level.",
        "5:00@easy,1% + 4:00@easy,2% + 4:00@easy,4% + 4:00@easy,6% + 4:00@easy,4% \
         + 4:00@easy,2% + 7:00@recovery,0%",
    ),
    (
        "hill-sprints",
        TemplateGroup::Hills,
        "Hill sprints",
        "Eight 20 s sprints at 8 % with 2 min slow rests. The deck stays up.",
        "10:00@easy,1% + 2:00@recovery,8% + 8x(0:20@repetition,8% + 2:00@recovery,8%) \
         + 10:00@easy,0%",
    ),
    (
        "long-hill-repeats",
        TemplateGroup::Hills,
        "Long hill repeats",
        "Five 3 min climbs at 5 % with 3 min on the flat between.",
        "10:00@easy,1% + 5x(3:00@steady,5% + 3:00@recovery,0%) + 10:00@easy,0%",
    ),
    (
        "rolling-hills",
        TemplateGroup::Hills,
        "Rolling hills",
        "An easy run over climbs of 4 % and 6 %.",
        "10:00@easy,1% + 4x(3:00@easy,4% + 2:00@easy,1% + 2:00@steady,6% + 3:00@easy,1%) \
         + 5:00@recovery,0%",
    ),
    (
        "strides",
        TemplateGroup::Sprints,
        "Strides",
        "An easy run, then six 20 s strides with long rests.",
        "15:00@easy + 6x(0:20@sprint + 1:40@recovery) + 5:00@easy",
    ),
    (
        "flying-sprints",
        TemplateGroup::Sprints,
        "Flying sprints",
        "Six times: 20 s to build up, 10 s flat out, 2:30 to recover.",
        "15:00@easy + 6x(0:20@steady + 0:10@sprint + 2:30@recovery) + 10:00@easy",
    ),
    (
        "fartlek",
        TemplateGroup::Fartlek,
        "Fartlek run",
        "Efforts of changing length and pace with easy running between.",
        "10:00@easy + 2:00@tempo + 2:00@easy + 1:00@interval + 1:00@easy + 3:00@tempo \
         + 2:00@easy + 0:30@repetition + 1:30@easy + 2:00@threshold + 2:00@easy \
         + 1:00@interval + 10:00@easy",
    ),
    (
        "surges",
        TemplateGroup::Fartlek,
        "Surges",
        "Ten times a minute at tempo and a minute easy.",
        "10:00@easy + 10x(1:00@tempo + 1:00@easy) + 10:00@easy",
    ),
    (
        "recovery-run",
        TemplateGroup::Easy,
        "Recovery run",
        "Thirty very easy minutes.",
        "5:00@recovery + 20:00@recovery + 5:00@recovery",
    ),
    (
        "easy-run",
        TemplateGroup::Easy,
        "Easy run",
        "Thirty easy minutes, eased in and out.",
        "5:00@recovery + 30:00@easy + 5:00@recovery",
    ),
    (
        "long-run-fast-finish",
        TemplateGroup::LongRun,
        "Long run, faster finish",
        "Fifty easy minutes, then the last ten steady.",
        "10:00@recovery + 50:00@easy + 10:00@steady + 5:00@recovery",
    ),
];

/// Whether `step` asks for the recovery zone.
fn in_recovery_zone(step: &Step) -> bool {
    matches!(
        step.target,
        Target::Zone {
            zone: ZoneRef::Builtin(ZoneKey::Recovery),
            ..
        }
    )
}

/// The blocks of a zone template. The shorthand gives the kinds; a single step in the
/// recovery zone that follows an effort (a work step or a repeat group) and is not the last
/// block is a recovery too.
fn zone_blocks(shorthand: &str) -> Vec<Block> {
    // Every entry of the table parses (pinned by a test); an entry that did not would give
    // a template without steps, which cannot be started.
    let mut blocks = shorthand
        .parse::<QuickEntry>()
        .map(|entry| entry.blocks)
        .unwrap_or_default();
    let last = blocks.len().saturating_sub(1);
    // Whether the block before is an effort: a repeat group, or a work step outside the
    // recovery zone.
    let mut after_effort = false;
    for (i, block) in blocks.iter_mut().enumerate() {
        match block {
            Block::Step(step) => {
                if after_effort && i < last && in_recovery_zone(step) {
                    step.kind = StepKind::Recover;
                }
                after_effort = step.kind == StepKind::Work && !in_recovery_zone(step);
            }
            Block::Repeat(_) => after_effort = true,
        }
    }
    blocks
}

/// Every built-in template in list order: grouped, the groups in the order of
/// [`TemplateGroup::ALL`], the reference workout first.
#[must_use]
pub fn library() -> Vec<Template> {
    let mut list = vec![Template {
        key: "reference",
        group: TemplateGroup::Intervals,
        description: "Ten 40 s efforts with 3 min of recovery between, at fixed paces.",
        workout: reference(WorkoutId::from_u128(1)),
    }];
    for (key, group, name, description, shorthand) in ZONE_TEMPLATES {
        let id = WorkoutId::from_u128(list.len() as u128 + 1);
        list.push(Template {
            key,
            group,
            description,
            workout: Workout {
                id,
                name: name.to_owned(),
                blocks: zone_blocks(shorthand),
            },
        });
    }
    list
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test setup with known-good input")]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::units::Speed;
    use crate::workout::plan::Plan;
    use crate::workout::target::{PaceTable, TodayOffset, resolve};
    use crate::workout::zones::{default_range, suggest};

    const ID: WorkoutId = WorkoutId::from_u128(42);
    const GRID: Speed = Speed::from_centi_kmh(10);

    fn shorthand(w: &Workout) -> String {
        QuickEntry {
            blocks: w.blocks.clone(),
        }
        .to_string()
    }

    fn template(key: &str) -> Template {
        library()
            .into_iter()
            .find(|t| t.key == key)
            .expect("a template")
    }

    /// Every step of `w` once, repeats not expanded.
    fn steps(w: &Workout) -> Vec<&Step> {
        w.blocks
            .iter()
            .flat_map(|b| match b {
                Block::Step(s) => std::slice::from_ref(s).iter(),
                Block::Repeat(r) => r.steps.iter(),
            })
            .collect()
    }

    #[test]
    fn reference_prints_as_in_the_plan() {
        assert_eq!(
            shorthand(&reference(ID)),
            "15:00@7:30 + 10x(0:40@5:30 + 3:00@9:00) + 10:00@7:30"
        );
    }

    #[test]
    fn no_template_is_named_like_a_group_or_like_another_template() {
        // A list reads a group's heading and a template's card by their names: each is one
        // of a kind.
        let list = library();
        let mut names: Vec<&str> = list.iter().map(|t| t.workout.name.as_str()).collect();
        names.extend(TemplateGroup::ALL.iter().map(|g| g.name()));
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total);
    }

    #[test]
    fn the_library_is_pinned_by_group() {
        let listed: Vec<(&str, &str)> = library().iter().map(|t| (t.group.name(), t.key)).collect();
        assert_eq!(
            listed,
            [
                ("Intervals", "reference"),
                ("Intervals", "five-by-one-km"),
                ("Intervals", "one-km-on-off"),
                ("Intervals", "four-hundreds"),
                ("Intervals", "eight-hundreds"),
                ("Intervals", "minute-on-off"),
                ("Intervals", "thirty-fifteen"),
                ("Intervals", "pyramid"),
                ("Tempo", "tempo-run"),
                ("Tempo", "cruise-intervals"),
                ("Tempo", "progression"),
                ("Hills", "hill-pyramid"),
                ("Hills", "hill-sprints"),
                ("Hills", "long-hill-repeats"),
                ("Hills", "rolling-hills"),
                ("Sprints", "strides"),
                ("Sprints", "flying-sprints"),
                ("Fartlek", "fartlek"),
                ("Fartlek", "surges"),
                ("Easy", "recovery-run"),
                ("Easy", "easy-run"),
                ("Long run", "long-run-fast-finish"),
            ]
        );
    }

    #[test]
    fn keys_names_and_ids_are_unique_and_the_groups_stand_together() {
        let list = library();
        let keys: BTreeSet<&str> = list.iter().map(|t| t.key).collect();
        let names: BTreeSet<&str> = list.iter().map(|t| t.workout.name.as_str()).collect();
        let ids: BTreeSet<u128> = list.iter().map(|t| t.workout.id.as_u128()).collect();
        assert_eq!((keys.len(), names.len(), ids.len()), (22, 22, 22));
        assert_eq!(list[0].workout.id, WorkoutId::from_u128(1));
        // Groups in the order of `TemplateGroup::ALL`, each in one piece.
        let groups: Vec<TemplateGroup> = list.iter().map(|t| t.group).collect();
        assert!(groups.is_sorted());
        let used: BTreeSet<TemplateGroup> = groups.into_iter().collect();
        assert_eq!(used.len(), TemplateGroup::ALL.len());
        for t in &list {
            assert!(
                !t.description.is_empty() && t.description.ends_with('.'),
                "{}",
                t.key
            );
            assert!(t.description.chars().count() <= 80, "{}", t.key);
        }
    }

    #[test]
    fn every_template_validates_starts_with_a_warm_up_and_ends_with_a_cool_down() {
        for t in library() {
            let w = &t.workout;
            assert_eq!(w.validate(), Ok(()), "{}", t.key);
            assert!(
                matches!(w.blocks.first(), Some(Block::Step(s)) if s.kind == StepKind::Warmup),
                "{}",
                t.key
            );
            assert!(
                matches!(w.blocks.last(), Some(Block::Step(s)) if s.kind == StepKind::Cooldown),
                "{}",
                t.key
            );
            assert!(Plan::new(w).steps().count() >= 3, "{}", t.key);
        }
    }

    #[test]
    fn every_zone_template_prints_as_written_and_parses_back() {
        let list = library();
        for (t, (key, .., text)) in list.iter().skip(1).zip(ZONE_TEMPLATES) {
            assert_eq!(t.key, key);
            let printed = shorthand(&t.workout);
            assert_eq!(printed, text, "{key}");
            // Parsing back gives the same steps; only the recoveries between single efforts
            // are marked by the library itself.
            assert_eq!(zone_blocks(&printed), t.workout.blocks, "{key}");
        }
    }

    #[test]
    fn every_zone_template_takes_every_speed_from_a_zone() {
        for t in library().iter().skip(1) {
            for step in steps(&t.workout) {
                assert!(
                    matches!(
                        step.target,
                        Target::Zone {
                            zone: ZoneRef::Builtin(_),
                            ..
                        }
                    ),
                    "{}",
                    t.key
                );
            }
        }
    }

    #[test]
    fn with_the_default_zones_every_template_stays_within_the_default_limits() {
        // 12.0 km/h and 10 %: the app's default limits.
        for t in library() {
            for step in steps(&t.workout) {
                let speed = resolve(step.target, &PaceTable::new(), TodayOffset::NONE, GRID)
                    .speed()
                    .expect("every step has a speed");
                assert!(
                    speed.centi_kmh() > 0 && speed.centi_kmh() <= 1200,
                    "{}",
                    t.key
                );
                let incline = step.incline.map_or(0, |i| i.deci_percent());
                assert!((0..=100).contains(&incline), "{}", t.key);
            }
        }
    }

    #[test]
    fn efforts_use_the_zone_their_length_calls_for() {
        let zone_of = |step: &Step| match step.target {
            Target::Zone {
                zone: ZoneRef::Builtin(zone),
                ..
            } => Some(zone),
            _ => None,
        };
        let work_zones = |key: &str| -> BTreeSet<ZoneKey> {
            steps(&template(key).workout)
                .into_iter()
                .filter(|s| s.kind == StepKind::Work)
                .filter_map(zone_of)
                .collect()
        };
        for key in [
            "five-by-one-km",
            "four-hundreds",
            "eight-hundreds",
            "minute-on-off",
            "pyramid",
        ] {
            assert_eq!(
                work_zones(key),
                BTreeSet::from([ZoneKey::Interval]),
                "{key}"
            );
        }
        assert_eq!(
            work_zones("thirty-fifteen"),
            BTreeSet::from([ZoneKey::Repetition])
        );
        assert_eq!(work_zones("strides"), BTreeSet::from([ZoneKey::Sprint]));
        assert!(work_zones("flying-sprints").contains(&ZoneKey::Sprint));
        assert_eq!(
            work_zones("cruise-intervals"),
            BTreeSet::from([ZoneKey::Threshold])
        );
        // The rests of the pyramid are recoveries, though they stand alone.
        let pyramid = template("pyramid");
        let kinds: Vec<StepKind> = steps(&pyramid.workout).iter().map(|s| s.kind).collect();
        assert_eq!(kinds.iter().filter(|k| **k == StepKind::Recover).count(), 4);
        assert_eq!(kinds.iter().filter(|k| **k == StepKind::Work).count(), 5);
    }

    #[test]
    fn hill_sessions_climb_and_stay_within_ten_percent() {
        for t in library() {
            let peak = steps(&t.workout)
                .iter()
                .filter_map(|s| s.incline)
                .map(|i| i.deci_percent())
                .max()
                .unwrap_or(0);
            if t.group == TemplateGroup::Hills {
                assert!((40..=100).contains(&peak), "{}: {peak}", t.key);
            } else {
                assert_eq!(peak, 0, "{}", t.key);
            }
        }
    }

    #[test]
    fn zone_steps_start_with_the_default_table() {
        for t in library().iter().skip(1) {
            for step in steps(&t.workout) {
                if let Target::Zone {
                    zone: ZoneRef::Builtin(zone),
                    speed,
                } = step.target
                {
                    assert_eq!(speed, default_range(zone).mid_speed(), "{}", t.key);
                }
            }
        }
    }

    #[test]
    fn a_threshold_of_4_25_puts_the_interval_efforts_between_3_50_and_4_10() {
        // What the owner of the zones does with a suggestion: the zone's middle speed.
        let zones = suggest(Pace::from_secs_per_km(265)).expect("in range");
        let interval = zones[ZoneKey::Interval.index()].mid_speed();
        let repetition = zones[ZoneKey::Repetition.index()].mid_speed();
        // 15.0 km/h is 4:00 /km; 16.4 km/h is 3:40 /km.
        assert_eq!(interval.snap(GRID), Speed::from_centi_kmh(1500));
        assert_eq!(repetition.snap(GRID), Speed::from_centi_kmh(1640));
        let pace = |speed: Speed| speed.to_pace().map_or(0, Pace::secs_per_km);
        assert!((230..=250).contains(&pace(interval)));
        assert!(pace(repetition) < 230);
    }
}
