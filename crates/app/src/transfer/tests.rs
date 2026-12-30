#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::num::NonZeroU16;
use std::time::Duration;

use fennecpace_core::units::{Distance, Incline, Speed};
use fennecpace_core::workout::model::{
    Block, DEFAULT_WALKING_SPEED, OuterRepeat, Repeat, Step, StepEnd, StepKind, Target, Workout,
    WorkoutId,
};

use super::collect::{Collector, TIME_OUT, Taken};
use super::link::Part;
use super::payload::{MAX_INFLATED, UnpackError, deflate, inflate, unpack};
use super::*;
use crate::backup::Scope;
use crate::model::settings::Settings;
use crate::model::workout_share::zwo::RacePaces;
use crate::zwo::Race;

/// A small generator, so the sample workouts differ as a user's do.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % below
    }

    fn id(&mut self) -> u128 {
        u128::from(self.next(u64::MAX)) << 64 | u128::from(self.next(u64::MAX))
    }
}

fn step(kind: StepKind, secs: u64, centi_kmh: u64, incline: Option<u64>) -> Step {
    Step {
        kind,
        end: StepEnd::Time(Duration::from_secs(secs)),
        target: Target::Speed(Speed::from_centi_kmh(
            u16::try_from(centi_kmh).expect("a speed"),
        )),
        incline: incline.map(|i| Incline::from_deci_percent(i16::try_from(i).expect("small"))),
        note: None,
        route: None,
    }
}

/// `n` workouts as a user makes them: each with its own random id, a name, a warm-up,
/// intervals of their own lengths and speeds, and a cool-down.
pub fn sample_workouts(n: usize) -> Vec<Workout> {
    const NAMES: [&str; 6] = [
        "Intervals",
        "Hills",
        "Tempo",
        "Easy run",
        "Pyramid",
        "Long run",
    ];
    let mut r = Numbers(7);
    (0..n)
        .map(|i| {
            let work = step(
                StepKind::Work,
                30 + 10 * r.next(30),
                1100 + 10 * r.next(60),
                (r.next(2) == 0).then(|| 10 * r.next(8)),
            );
            let recover = step(
                StepKind::Recover,
                60 + 15 * r.next(8),
                700 + 10 * r.next(30),
                None,
            );
            Workout {
                id: WorkoutId::from_u128(r.id()),
                name: format!("{} {}", NAMES[i % NAMES.len()], i + 1),
                blocks: vec![
                    Block::Step(step(
                        StepKind::Warmup,
                        300 + 60 * r.next(10),
                        800 + 10 * r.next(20),
                        None,
                    )),
                    Block::Repeat(Repeat {
                        count: NonZeroU16::new(u16::try_from(3 + r.next(8)).expect("small"))
                            .expect("not zero"),
                        steps: vec![work, recover],
                        skip_last_recovery: true,
                    }),
                    Block::Step(step(StepKind::Cooldown, 300, 800, None)),
                ],
            }
        })
        .collect()
}

fn bytes_of(len: usize) -> Vec<u8> {
    let mut r = Numbers(3);
    (0..len)
        .map(|_| u8::try_from(r.next(256)).expect("a byte"))
        .collect()
}

fn parts(len: usize) -> Result<Vec<Part>, TooMuch> {
    codes(&bytes_of(len))
}

/// Every part through its link text and back, as a scan hands it over.
fn scanned(parts: &[Part]) -> Vec<Part> {
    parts
        .iter()
        .map(|p| Part::parse(p.to_text().expose()).expect("a link"))
        .collect()
}

fn collect_all(collector: &mut Collector, parts: Vec<Part>) -> Taken {
    let mut last = None;
    for part in parts {
        last = Some(collector.take(part));
    }
    last.expect("at least one part")
}

#[test]
fn sizes_of_typical_data() {
    // Printed for the record (`--nocapture`); the asserts hold the claims of the module doc.
    let settings = Settings::default();
    let mut last_codes = 0;
    for n in [0, 1, 5, 10, 20, 40, 60] {
        let set = encode(&settings, &sample_workouts(n)).expect("fits");
        println!(
            "settings and {n} workouts: {} bytes packed, {} codes",
            set.bytes,
            set.links.len()
        );
        assert!(set.links.len() >= last_codes);
        last_codes = set.links.len();
    }
    let alone = encode(&settings, &[]).expect("fits");
    assert_eq!(alone.links.len(), 1);
    assert!(alone.bytes < 900, "{}", alone.bytes);
    assert!(
        encode(&settings, &sample_workouts(10))
            .expect("fits")
            .links
            .len()
            <= 2
    );
}

#[test]
fn an_empty_data_set_makes_one_code_and_comes_back() {
    let settings = Settings::default();
    let set = encode(&settings, &[]).expect("fits");
    assert_eq!(set.links.len(), 1);
    let part = Part::parse(set.links[0].expose()).expect("a link");
    let Taken::Complete(bytes) = Collector::default().take(part) else {
        panic!("one code is the whole set");
    };
    let data = unpack(&bytes)
        .expect("readable")
        .into_everything()
        .expect("everything");
    assert!(data.workouts.is_empty());
    assert_eq!(data.scope, Scope::SettingsAndWorkouts);
    assert_eq!(
        data.settings,
        Settings {
            safety_notice: 0,
            ..settings
        }
    );
}

#[test]
fn exactly_one_codes_worth_is_one_code_and_one_byte_more_is_two() {
    let one = parts(BYTES_PER_CODE).expect("fits");
    assert_eq!(one.len(), 1);
    assert_eq!((one[0].index, one[0].count), (1, 1));
    let two = parts(BYTES_PER_CODE + 1).expect("fits");
    assert_eq!(two.len(), 2);
    assert_eq!(two[0].bytes.len(), BYTES_PER_CODE);
    assert_eq!(two[1].bytes.len(), 1);
    assert_eq!((two[1].index, two[1].count), (2, 2));
    assert_eq!(two[0].set, two[1].set);
    assert_eq!(two[0].set, checksum(&bytes_of(BYTES_PER_CODE + 1)));
}

#[test]
fn exactly_the_cap_is_shown_and_one_byte_more_is_too_much() {
    let at_cap = parts(MAX_CODES * BYTES_PER_CODE).expect("fits");
    assert_eq!(at_cap.len(), MAX_CODES);
    assert!(at_cap.iter().all(|p| p.bytes.len() == BYTES_PER_CODE));
    let Taken::Complete(bytes) = collect_all(&mut Collector::default(), scanned(&at_cap)) else {
        panic!("complete");
    };
    assert_eq!(bytes, bytes_of(MAX_CODES * BYTES_PER_CODE));

    assert_eq!(
        parts(MAX_CODES * BYTES_PER_CODE + 1),
        Err(TooMuch::Codes(MAX_CODES + 1))
    );
    assert_eq!(codes(&[]), Err(TooMuch::Empty));
}

#[test]
fn too_many_workouts_for_the_cap_are_refused_with_the_count() {
    let Err(TooMuch::Codes(n)) = encode(&Settings::default(), &sample_workouts(600)) else {
        panic!("too much");
    };
    assert!(n > MAX_CODES, "{n}");
}

#[test]
fn parts_in_any_order_make_the_set() {
    let bytes = bytes_of(3 * BYTES_PER_CODE - 10);
    let set = scanned(&codes(&bytes).expect("fits"));
    let mut collector = Collector::default();
    assert_eq!(
        collector.take(set[2].clone()),
        Taken::Added {
            have: 1,
            count: 3,
            dropped: None
        }
    );
    assert_eq!(collector.slots(), [false, false, true]);
    assert_eq!(
        collector.take(set[0].clone()),
        Taken::Added {
            have: 2,
            count: 3,
            dropped: None
        }
    );
    assert_eq!(collector.take(set[1].clone()), Taken::Complete(bytes));
    assert!(collector.slots().is_empty(), "empty again");
}

#[test]
fn a_repeated_part_is_ignored() {
    let bytes = bytes_of(2 * BYTES_PER_CODE);
    let set = scanned(&codes(&bytes).expect("fits"));
    let mut collector = Collector::default();
    collector.take(set[0].clone());
    assert_eq!(
        collector.take(set[0].clone()),
        Taken::Repeated { have: 1, count: 2 }
    );
    assert_eq!(collector.take(set[1].clone()), Taken::Complete(bytes));
}

#[test]
fn a_part_twice_with_other_bytes_drops_the_set() {
    let set = scanned(&parts(2 * BYTES_PER_CODE).expect("fits"));
    let mut collector = Collector::default();
    collector.take(set[0].clone());
    let mut other = set[0].clone();
    other.bytes[5] ^= 1;
    assert_eq!(collector.take(other), Taken::Conflict);
    assert!(collector.slots().is_empty());
}

#[test]
fn a_part_of_another_set_in_between_drops_the_half_collected_one() {
    let first = scanned(&parts(3 * BYTES_PER_CODE).expect("fits"));
    let second_bytes = bytes_of(2 * BYTES_PER_CODE - 1);
    let second = scanned(&codes(&second_bytes).expect("fits"));
    assert_ne!(first[0].set, second[0].set);
    let mut collector = Collector::default();
    collector.take(first[0].clone());
    collector.take(first[1].clone());
    assert_eq!(
        collector.take(second[1].clone()),
        Taken::Added {
            have: 1,
            count: 2,
            dropped: Some((2, 3))
        }
    );
    assert_eq!(collector.set(), Some(second[0].set));
    // The last part of the first set now starts that set anew, dropping the second.
    assert_eq!(
        collector.take(first[2].clone()),
        Taken::Added {
            have: 1,
            count: 3,
            dropped: Some((1, 2))
        }
    );
    let mut again = Collector::default();
    assert_eq!(
        collect_all(&mut again, second),
        Taken::Complete(second_bytes)
    );
}

#[test]
fn a_missing_part_never_completes_and_the_set_times_out() {
    let set = scanned(&parts(3 * BYTES_PER_CODE).expect("fits"));
    let mut collector = Collector::default();
    collector.take(set[0].clone());
    collector.take(set[2].clone());
    assert_eq!(collector.slots(), [true, false, true]);
    let step = Duration::from_secs(1);
    let mut waited = Duration::ZERO;
    while waited + step < TIME_OUT {
        assert_eq!(collector.tick(step), None);
        waited += step;
    }
    // A repeated part is no progress: it does not restart the time-out.
    assert!(matches!(
        collector.take(set[0].clone()),
        Taken::Repeated { .. }
    ));
    assert_eq!(collector.tick(step), Some((2, 3)));
    assert!(collector.slots().is_empty());
    assert_eq!(collector.tick(TIME_OUT), None, "nothing left to drop");
}

#[test]
fn a_new_part_restarts_the_time_out() {
    let set = scanned(&parts(3 * BYTES_PER_CODE).expect("fits"));
    let mut collector = Collector::default();
    collector.take(set[0].clone());
    assert_eq!(collector.tick(TIME_OUT - Duration::from_secs(1)), None);
    collector.take(set[1].clone());
    assert_eq!(collector.tick(TIME_OUT - Duration::from_secs(1)), None);
    assert_eq!(collector.tick(Duration::from_secs(1)), Some((2, 3)));
}

#[test]
fn a_corrupted_byte_fails_the_checksum() {
    let bytes = bytes_of(2 * BYTES_PER_CODE);
    let mut set = scanned(&codes(&bytes).expect("fits"));
    set[1].bytes[17] ^= 0x40;
    assert_eq!(collect_all(&mut Collector::default(), set), Taken::Damaged);
}

#[test]
fn a_link_cut_inside_its_data_fails_the_checksum() {
    let bytes = bytes_of(BYTES_PER_CODE + 300);
    let set = codes(&bytes).expect("fits");
    let text = set[1].to_text();
    // Cut at a place where base64 still reads: four characters fewer, three bytes fewer.
    // Three characters fewer: one group, two bytes fewer.
    let cut = &text.expose()[..text.len() - 3];
    let short = Part::parse(cut).expect("still a link");
    assert_eq!(short.bytes.len(), set[1].bytes.len() - 2);
    let mut collector = Collector::default();
    collector.take(set[0].clone());
    assert_eq!(collector.take(short), Taken::Damaged);
}

#[test]
fn a_decompression_bomb_is_stopped_while_inflating() {
    let bomb = deflate(&vec![0; 32 * MAX_INFLATED]).expect("packed");
    // A few kilobytes, within the codes' cap, that would unpack to 8 MiB.
    assert!(bomb.len() < MAX_CODES * BYTES_PER_CODE, "{}", bomb.len());
    assert_eq!(inflate(&bomb), Err(UnpackError::TooBig));
    assert_eq!(unpack(&bomb), Err(UnpackError::TooBig));
    // Exactly at the cap is read; one byte more is not.
    let at_cap = deflate(&vec![0; MAX_INFLATED]).expect("packed");
    assert_eq!(inflate(&at_cap).map(|v| v.len()), Ok(MAX_INFLATED));
    let over = deflate(&vec![0; MAX_INFLATED + 1]).expect("packed");
    assert_eq!(inflate(&over), Err(UnpackError::TooBig));
}

#[test]
fn a_sender_refuses_more_data_than_a_receiver_unpacks() {
    let long_name = Workout {
        id: WorkoutId::from_u128(9),
        name: "x".repeat(MAX_INFLATED),
        blocks: Vec::new(),
    };
    assert_eq!(
        encode(&Settings::default(), &[long_name]),
        Err(TooMuch::Codes(MAX_CODES + 1))
    );
}

#[test]
fn broken_or_foreign_bytes_are_no_data_set() {
    // Not DEFLATE at all, cut short, or followed by more.
    assert_eq!(unpack(&[0xff, 0xff, 0xff]), Err(UnpackError::Damaged));
    let good =
        deflate(&payload::binary(&Settings::default(), &sample_workouts(3))).expect("packed");
    assert!(unpack(&good).is_ok());
    assert_eq!(unpack(&good[..good.len() - 2]), Err(UnpackError::Damaged));
    let mut longer = good.clone();
    longer.push(0);
    assert_eq!(unpack(&longer), Err(UnpackError::Damaged));
    // Valid DEFLATE of something else: text, nothing, another layout version.
    for bytes in [&br#"{"settings":{}}"#[..], b"", &[3, 3, 0]] {
        let packed = deflate(bytes).expect("packed");
        assert!(
            matches!(unpack(&packed), Err(UnpackError::Unreadable(_))),
            "{bytes:?}"
        );
    }
    let newer = deflate(&[3, 3, 0]).expect("packed");
    let Err(UnpackError::Unreadable(why)) = unpack(&newer) else {
        panic!("refused");
    };
    assert!(why.contains("newer FennecPace"), "{why}");
}

#[test]
fn settings_workouts_and_zones_round_trip_and_device_settings_stay_home() {
    let mut settings = Settings {
        cap_speed: 1450,
        hr_sensor: Some("AA:BB:CC:DD:EE:FF".to_owned()),
        safety_notice: 3,
        ..Settings::default()
    };
    settings.hr_zones.max = 191;
    settings.pace_zones.rename(2, "Steady");
    let workouts = sample_workouts(80);
    let set = encode(&settings, &workouts).expect("fits");
    assert!(set.links.len() > 1, "{}", set.links.len());
    let mut parts = scanned(
        &set.links
            .iter()
            .map(|l| Part::parse(l.expose()).expect("a link"))
            .collect::<Vec<_>>(),
    );
    parts.reverse();
    let Taken::Complete(bytes) = collect_all(&mut Collector::default(), parts) else {
        panic!("complete");
    };
    assert_eq!(bytes.len(), set.bytes);
    let data = unpack(&bytes)
        .expect("readable")
        .into_everything()
        .expect("everything");
    assert_eq!(data.workouts, workouts);
    assert_eq!(data.settings.hr_zones, settings.hr_zones);
    assert_eq!(data.settings.pace_zones, settings.pace_zones);
    assert_eq!(data.settings.cap_speed, 1450);
    assert_eq!(data.settings.hr_sensor, None);
    assert_eq!(data.settings.safety_notice, 0);
}

#[test]
fn a_route_round_trips_in_both_kinds_of_set() {
    let workouts = vec![crate::test_route::on_hill()];
    let bytes = codec::encode(&Settings::default(), &workouts);
    let (_, read) = codec::decode_everything(&bytes).expect("readable");
    assert_eq!(read, workouts);
    let Ok(codec::DataSet::Workouts(read)) = codec::decode(&codec::encode_workouts(&workouts))
    else {
        panic!("a set of workouts");
    };
    assert_eq!(read[0].1, workouts[0].blocks);
}

#[test]
fn an_outer_group_round_trips_in_both_kinds_of_set() {
    let workouts = vec![Workout {
        id: WorkoutId::from_u128(0x200),
        name: "Sets".to_owned(),
        blocks: vec![
            Block::Step(step(StepKind::Warmup, 600, 900, None)),
            Block::Outer(OuterRepeat {
                count: NonZeroU16::new(3).expect("3"),
                skip_last_recovery: true,
                blocks: vec![
                    Block::Repeat(Repeat {
                        count: NonZeroU16::new(4).expect("4"),
                        skip_last_recovery: false,
                        steps: vec![
                            step(StepKind::Work, 40, 1600, Some(10)),
                            step(StepKind::Recover, 180, 890, None),
                        ],
                    }),
                    Block::Step(step(StepKind::Recover, 300, 890, None)),
                ],
            }),
            Block::Outer(OuterRepeat {
                count: NonZeroU16::MAX,
                skip_last_recovery: false,
                blocks: vec![],
            }),
        ],
    }];
    let bytes = codec::encode(&Settings::default(), &workouts);
    let (_, read) = codec::decode_everything(&bytes).expect("readable");
    assert_eq!(read, workouts);
    let alone = codec::encode_workouts(&workouts);
    let Ok(codec::DataSet::Workouts(read)) = codec::decode(&alone) else {
        panic!("a set of workouts");
    };
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].1, workouts[0].blocks);
}

#[test]
fn packed_bytes_print_as_their_length() {
    assert_eq!(format!("{:?}", Packed(vec![1, 2, 3])), "Packed(3 bytes)");
}

/// The binary layout ([`codec`]): every field and value both ways, and a defensive reader.
mod layout {
    use fennecpace_core::units::Pace;
    use fennecpace_core::workout::model::PaceId;
    use fennecpace_core::workout::zones::{ZoneId, ZoneKey, ZoneRef};

    use super::*;
    use crate::model::types::{AutoLapChoice, Density, Units, Volume};
    use crate::model::voice::VoiceMessages;
    use crate::model::voices::VoiceChoice;
    use crate::transfer::codec::{self, CodecError};

    /// Settings with every field away from its default.
    fn unusual_settings() -> Settings {
        let mut zones = crate::model::pace_zones::PaceZones::default();
        zones.rename(3, "Comfortably hard");
        zones.set_fast(3, 330);
        let own = zones.add().expect("room");
        zones.rename(own, "Marathon");
        zones
            .set_threshold_pace(Some(Pace::from_secs_per_km(265)))
            .expect("in range");
        zones.set_threshold_hr(Some(176));
        let defaults = Settings::default();
        Settings {
            version: 3,
            units: Units::Imperial,
            auto_lap: AutoLapChoice::Custom,
            auto_lap_custom_m: 1234,
            lap_sound: !defaults.lap_sound,
            auto_lap_in_workouts: !defaults.auto_lap_in_workouts,
            countdown_beeps: !defaults.countdown_beeps,
            sounds: !defaults.sounds,
            volume: Volume::Loud,
            voice_cues: !defaults.voice_cues,
            voice: VoiceChoice::ALL[3],
            voice_messages: VoiceMessages {
                connection_lost: !defaults.voice_messages.connection_lost,
                next_step: !defaults.voice_messages.next_step,
                step_start: !defaults.voice_messages.step_start,
                end_of_workout: !defaults.voice_messages.end_of_workout,
                treadmill_changes: !defaults.voice_messages.treadmill_changes,
            },
            keep_screen_on: !defaults.keep_screen_on,
            pin_app: false,
            gentle_stop: !defaults.gentle_stop,
            // Not carried.
            gentle_stop_speed: defaults.gentle_stop_speed,
            incline_step: defaults.incline_step,
            zwo_workouts: defaults.zwo_workouts,
            map_pictures: defaults.map_pictures,
            zwo_race: defaults.zwo_race,
            zwo_paces: defaults.zwo_paces,
            export_fit_on_finish: !defaults.export_fit_on_finish,
            density: Density::Compact,
            cap_speed: 1450,
            cap_incline: 35,
            ramp_rate: 70,
            ramp_lead: !defaults.ramp_lead,
            features: vec!["phone-transfer".to_owned(), "a-newer-flag".to_owned()],
            features_off: vec!["machine-check".to_owned()],
            hr_sensor: None,
            heart_rate_sensors: !defaults.heart_rate_sensors,
            heart_rate_zones: !defaults.heart_rate_zones,
            hr_zones: crate::model::zones::HrZones {
                max: 187,
                custom: Some([100, 120, 140, 160, 175]),
            },
            pace_zones: Box::new(zones),
            record_logs: !defaults.record_logs,
            quick_speeds: vec![500, 850, 1320],
            quick_inclines: vec![-20, 0, 45],
            workout_profile_collapsed: !defaults.workout_profile_collapsed,
            foot_pod: !defaults.foot_pod,
            check_updates: !defaults.check_updates,
            safety_notice: 0,
        }
    }

    /// A workout with every step kind, end, target and option.
    fn every_kind_of_step() -> Workout {
        let mut steps = Vec::new();
        let kinds = [
            StepKind::Warmup,
            StepKind::Work,
            StepKind::Recover,
            StepKind::Cooldown,
            StepKind::Other,
        ];
        let ends = [
            StepEnd::Time(Duration::from_secs(600)),
            StepEnd::Time(Duration::from_millis(90_500)),
            StepEnd::Distance(Distance::from_metres(400)),
            StepEnd::Open,
        ];
        let mut targets = vec![
            Target::Keep,
            Target::NoTarget {
                speed: DEFAULT_WALKING_SPEED,
            },
            Target::Pace(Pace::from_secs_per_km(330)),
            Target::Speed(Speed::from_centi_kmh(1250)),
            Target::Speed(Speed::from_centi_kmh(1255)),
            Target::Speed(Speed::from_centi_kmh(u16::MAX)),
            Target::Named(PaceId::from_u128(u128::MAX - 5)),
            Target::Zone {
                zone: ZoneRef::Custom(ZoneId::from_u128(3)),
                speed: Speed::from_centi_kmh(1111),
            },
        ];
        targets.extend(ZoneKey::ALL.map(|key| Target::Zone {
            zone: ZoneRef::Builtin(key),
            speed: Speed::from_centi_kmh(900),
        }));
        for (i, target) in targets.into_iter().enumerate() {
            steps.push(Step {
                kind: kinds[i % kinds.len()],
                end: ends[i % ends.len()],
                target,
                incline: (i % 3 != 0)
                    .then(|| Incline::from_deci_percent(i16::try_from(i).expect("small") * 7 - 40)),
                note: (i % 4 == 1).then(|| format!("note «{i}»")),
                route: None,
            });
        }
        let (first, rest) = steps.split_at(3);
        Workout {
            id: WorkoutId::from_u128(u128::MAX),
            name: "Everything ✓".to_owned(),
            blocks: first
                .iter()
                .cloned()
                .map(Block::Step)
                .chain([
                    Block::Repeat(Repeat {
                        count: NonZeroU16::new(u16::MAX).expect("not zero"),
                        steps: rest.to_vec(),
                        skip_last_recovery: true,
                    }),
                    Block::Repeat(Repeat {
                        count: NonZeroU16::new(1).expect("not zero"),
                        steps: Vec::new(),
                        skip_last_recovery: false,
                    }),
                ])
                .collect(),
        }
    }

    #[test]
    fn every_setting_and_step_comes_back() {
        let settings = unusual_settings();
        let workouts = vec![
            every_kind_of_step(),
            Workout {
                id: WorkoutId::from_u128(0),
                name: String::new(),
                blocks: Vec::new(),
            },
        ];
        let bytes = codec::encode(&settings, &workouts);
        assert_eq!(bytes[0], codec::VERSION);
        let (read, read_workouts) = codec::decode_everything(&bytes).expect("readable");
        assert_eq!(read, settings.clone().sanitized());
        assert_eq!(read, settings);
        assert_eq!(read_workouts, workouts);
    }

    #[test]
    fn every_enum_value_and_voice_comes_back() {
        for units in [Units::Metric, Units::Imperial] {
            for auto_lap in [
                AutoLapChoice::Off,
                AutoLapChoice::OneKm,
                AutoLapChoice::OneMile,
                AutoLapChoice::Custom,
            ] {
                for density in [Density::Auto, Density::Touch, Density::Compact] {
                    for volume in [Volume::Quiet, Volume::Normal, Volume::Loud] {
                        let settings = Settings {
                            units,
                            auto_lap,
                            density,
                            volume,
                            ..Settings::default()
                        };
                        let bytes = codec::encode(&settings, &[]);
                        assert_eq!(
                            codec::decode_everything(&bytes).expect("readable").0,
                            settings
                        );
                    }
                }
            }
        }
        for voice in VoiceChoice::ALL {
            let settings = Settings {
                voice,
                ..Settings::default()
            };
            let bytes = codec::encode(&settings, &[]);
            assert_eq!(
                codec::decode_everything(&bytes).expect("readable").0.voice,
                voice
            );
        }
    }

    #[test]
    fn the_device_settings_are_not_carried() {
        let mut paces = RacePaces::default();
        paces.set(
            Race::Half,
            Some(fennecpace_core::units::Pace::from_secs_per_km(260)),
        );
        let settings = Settings {
            hr_sensor: Some("AA:BB:CC:DD:EE:FF".to_owned()),
            safety_notice: 7,
            pin_app: true,
            gentle_stop_speed: 150,
            incline_step: 10,
            zwo_workouts: true,
            zwo_race: Race::Half,
            zwo_paces: Box::new(paces),
            ..Settings::default()
        };
        let bytes = codec::encode(&settings, &[]);
        assert!(!bytes.windows(5).any(|w| w == b"AA:BB"));
        let read = codec::decode_everything(&bytes).expect("readable").0;
        assert!(!read.pin_app);
        assert_eq!(
            (read.zwo_workouts, read.zwo_race, read.zwo_paces),
            (false, Race::default(), Box::default())
        );
        assert_eq!(
            read.gentle_stop_speed,
            Settings::default().gentle_stop_speed
        );
        assert_eq!(read.incline_step, Settings::default().incline_step);
        assert_eq!((read.hr_sensor, read.safety_notice), (None, 0));
    }

    #[test]
    fn out_of_range_settings_are_repaired_as_at_start() {
        let settings = Settings {
            cap_speed: u16::MAX,
            ramp_rate: 0,
            quick_speeds: vec![u16::MAX, 3],
            ..Settings::default()
        };
        let read = codec::decode_everything(&codec::encode(&settings, &[]))
            .expect("readable")
            .0;
        assert_eq!(read, settings.sanitized());
        assert_ne!(read.cap_speed, u16::MAX);
    }

    #[test]
    fn a_reader_survives_every_cut_and_every_changed_byte() {
        let bytes = codec::encode(&unusual_settings(), &[every_kind_of_step()]);
        for end in 0..bytes.len() {
            assert!(codec::decode(&bytes[..end]).is_err(), "cut at {end}");
        }
        // Any byte changed to any of a few values: an answer, never a panic.
        for at in 0..bytes.len() {
            for value in [0x00, 0x01, 0x7f, 0x80, 0xff] {
                let mut changed = bytes.clone();
                changed[at] = value;
                let _ = codec::decode(&changed);
            }
        }
    }

    /// The settings of the default, without the workouts block: a base to append to.
    fn head() -> Vec<u8> {
        let mut bytes = codec::encode(&Settings::default(), &[]);
        assert_eq!(bytes.pop(), Some(0), "the count of no workouts");
        bytes
    }

    fn broken(bytes: &[u8]) -> &'static str {
        match codec::decode_everything(bytes) {
            Err(CodecError::Broken(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn values_out_of_the_layout_are_refused() {
        assert_eq!(codec::decode(&[3]), Err(CodecError::Version(3)));
        assert_eq!(codec::decode(&[0]), Err(CodecError::Version(0)));
        assert!(
            CodecError::Version(2)
                .to_string()
                .contains("newer FennecPace")
        );
        assert_eq!(broken(&[]), "it ends too early");
        let base = codec::encode(&Settings::default(), &[]);
        // Byte 1 is the settings version (one byte), byte 2 the enums, byte 3 the switches.
        let with = |at: usize, value: u8| {
            let mut bytes = base.clone();
            bytes[at] = value;
            bytes
        };
        assert_eq!(broken(&with(2, 3 << 3)), "an unknown density");
        assert_eq!(broken(&with(2, 3 << 5)), "an unknown volume");
        assert_eq!(broken(&with(2, 0x80)), "unknown settings bits");
        // An overlong spelling of the settings version: 0x83 0x00 is 3 with a byte too many.
        let mut overlong = base.clone();
        overlong.splice(1..2, [0x83, 0x00]);
        assert_eq!(broken(&overlong), "a number spelt with extra bytes");
        // A settings version past u32.
        let mut huge = base.clone();
        huge.splice(1..2, [0xff, 0xff, 0xff, 0xff, 0x7f]);
        assert_eq!(broken(&huge), "a number out of range");
        let mut trailing = base.clone();
        trailing.push(0);
        assert_eq!(broken(&trailing), "bytes after the end");
    }

    #[test]
    fn workouts_out_of_the_layout_are_refused() {
        let workout = |body: &[u8]| {
            let mut bytes = head();
            bytes.push(1);
            bytes.extend_from_slice(&[7; 16]);
            bytes.push(0); // An empty name.
            bytes.extend_from_slice(body);
            bytes
        };
        assert!(
            codec::decode_everything(&workout(&[0])).is_ok(),
            "no blocks"
        );
        // A count larger than the bytes left.
        assert_eq!(broken(&workout(&[100])), "a count larger than the data");
        // A repeat of 0 rounds, with unknown bits.
        assert_eq!(broken(&workout(&[1, 0x80, 0, 0])), "a repeat count of 0");
        assert_eq!(
            broken(&workout(&[1, 0x82, 1, 0])),
            "a repeat with unknown bits"
        );
        // An outer group: empty is read (the import's checks refuse it), 0 rounds, unknown
        // bits and an outer group inside one are not.
        assert!(codec::decode_everything(&workout(&[1, 0xc1, 2, 0])).is_ok());
        assert_eq!(broken(&workout(&[1, 0xc0, 0, 0])), "a repeat count of 0");
        assert_eq!(
            broken(&workout(&[1, 0xc2, 1, 0])),
            "a repeat with unknown bits"
        );
        assert_eq!(
            broken(&workout(&[1, 0xc0, 2, 1, 0xc0, 2, 0])),
            "an outer group in an outer group"
        );
        // Steps: an unknown kind, an unknown target, a zone without a speed, a built-in zone
        // past the table, a step with bit 7 inside a repeat.
        assert_eq!(
            broken(&workout(&[1, 0x05 | 3 << 3, 0])),
            "an unknown step kind"
        );
        assert_eq!(broken(&workout(&[1, 3 << 3, 8])), "an unknown target");
        // A route: its text missing, and one that is not a route.
        assert_eq!(broken(&workout(&[1, 3 << 3, 7])), "it ends too early");
        assert!(codec::decode_everything(&workout(&[1, 3 << 3, 7, 1, b'x', 5])).is_err());
        assert_eq!(
            broken(&workout(&[1, 3 << 3, 16, 0])),
            "a pace zone step without a speed"
        );
        assert_eq!(broken(&workout(&[1, 3 << 3, 24, 5])), "an unknown target");
        assert_eq!(
            broken(&workout(&[1, 0x80, 1, 1, 0x80])),
            "a step with unknown bits"
        );
        // A speed in 0.1 km/h past the type, a note that is not UTF-8.
        assert_eq!(
            broken(&workout(&[1, 3 << 3, 3, 0xff, 0xff, 0x03])),
            "a number out of range"
        );
        assert_eq!(
            broken(&workout(&[1, 3 << 3 | 0x40, 0, 2, 0xc3, 0x28])),
            "a text that is not UTF-8"
        );
        // Two workouts with one id.
        let mut twice = head();
        twice.push(2);
        for _ in 0..2 {
            twice.extend_from_slice(&[7; 16]);
            twice.extend_from_slice(&[0, 0]);
        }
        assert_eq!(broken(&twice), "two workouts with one id");
    }

    #[test]
    fn an_unknown_feature_or_voice_key_is_kept_or_falls_back() {
        let settings = Settings {
            features: vec!["from-the-future".to_owned()],
            ..Settings::default()
        };
        let read = codec::decode_everything(&codec::encode(&settings, &[]))
            .expect("readable")
            .0;
        assert_eq!(read.features, ["from-the-future"]);
        // A table entry past the table is refused: find the voice's byte by changing it.
        let one = codec::encode(
            &Settings {
                voice: VoiceChoice::ALL[0],
                ..Settings::default()
            },
            &[],
        );
        let other = codec::encode(
            &Settings {
                voice: VoiceChoice::ALL[1],
                ..Settings::default()
            },
            &[],
        );
        let at = (0..one.len())
            .find(|&i| one[i] != other[i])
            .expect("the voice");
        let mut bytes = one;
        bytes[at] = 200;
        assert_eq!(broken(&bytes), "an unknown table entry");
    }

    /// Prints the sizes for the record (`--nocapture`) and holds the claims of the module
    /// docs: smaller than the JSON before, and how much one code carries.
    #[test]
    fn sizes_against_the_json_and_per_code() {
        let library: Vec<Workout> = fennecpace_core::workout::templates::library()
            .into_iter()
            .map(|t| t.workout)
            .collect();
        // The reference: today's workout file (JSON) packed with DEFLATE, against the layout's
        // workouts block raw and packed, for the built-in workouts as they are.
        for (n, reference) in [(1, 290), (5, 518), (10, 752), (22, 1255)] {
            let list = &library[..n.min(library.len())];
            let refs: Vec<&Workout> = list.iter().collect();
            let json = crate::workout_file::export(&refs).expect("a file");
            let json_packed = deflate(&json).expect("packed").len();
            let block = codec::workouts_block(list);
            let packed = deflate(&block).expect("packed").len();
            println!(
                "{n} built-in workouts: JSON {} B, JSON+DEFLATE {json_packed} B (owner's \
                 measure {reference} B); binary {} B, binary+DEFLATE {packed} B",
                json.len(),
                block.len()
            );
            assert!(packed < reference && packed < json_packed, "{n}: {packed}");
        }
        let settings = Settings::default();
        let alone = payload::binary(&settings, &[]);
        let alone_packed = deflate(&alone).expect("packed").len();
        let unusual = payload::binary(&unusual_settings(), &[]);
        println!(
            "settings: binary {} B, packed {alone_packed} B; settings away from every default \
             with an own zone: binary {} B, packed {} B",
            alone.len(),
            unusual.len(),
            deflate(&unusual).expect("packed").len()
        );
        // How many user workouts (own random ids) fit with the settings in one code.
        let fit = |list: &dyn Fn(usize) -> Vec<Workout>| {
            (0..400)
                .take_while(|n| encode(&settings, &list(*n)).is_ok_and(|set| set.links.len() == 1))
                .last()
                .unwrap_or(0)
        };
        let own = fit(&sample_workouts);
        let built_in = encode(&settings, &library).expect("fits");
        println!(
            "one code ({BYTES_PER_CODE} B): settings and {own} of the sample workouts; settings and \
             all {} built-in workouts: {} B in {} code(s); eight codes: {} B",
            library.len(),
            built_in.bytes,
            built_in.links.len(),
            MAX_CODES * BYTES_PER_CODE
        );
        assert!(own >= 20, "{own}");
    }
}

/// An "everything" set is the set release 0.2.1 makes and reads, byte for byte: the layout
/// bytes and the packed bytes of fixed data hash to the values that 0.2.1's code gave for
/// them (measured on 0.2.1 before the workouts-only sets were added).
#[test]
fn an_everything_set_is_byte_identical_to_release_0_2_1() {
    let mut settings = Settings {
        cap_speed: 1450,
        record_logs: true,
        ..Settings::default()
    };
    settings.hr_zones.max = 191;
    settings.pace_zones.rename(2, "Steady");
    let workouts = sample_workouts(12);
    let binary = payload::binary(&settings, &workouts);
    let set = encode(&settings, &workouts).expect("fits");
    let first = set.links[0].expose();
    assert_eq!((binary.len(), checksum(&binary)), (678, 0x6a01_cfc7));
    assert_eq!((set.bytes, set.set, set.links.len()), (503, 0x16e2_f0e0, 1));
    assert_eq!(first.len(), 784);
    assert!(
        first.starts_with("fennecpace://data?116E2F0E011"),
        "{first}"
    );
    assert!(first.ends_with("7WMNK$Y73E10"), "{first}");
}

/// Workouts alone ("Workouts only"): layout version 2, no settings, no ids.
mod workouts_alone {
    use fennecpace_core::workout::model::PaceId;

    use super::*;
    use crate::transfer::codec::{self, CodecError, DataSet, VERSION, VERSION_WORKOUTS};
    use crate::transfer::payload::Unpacked;

    /// Collected, checksum checked and unpacked, as a receiver does.
    fn received(set: &CodeSet) -> Unpacked {
        let parts = set
            .links
            .iter()
            .map(|l| Part::parse(l.expose()).expect("a link"))
            .collect();
        let Taken::Complete(bytes) = collect_all(&mut Collector::default(), parts) else {
            panic!("complete");
        };
        unpack(&bytes).expect("readable")
    }

    fn named(workouts: &[Workout]) -> Vec<(String, Vec<Block>)> {
        workouts
            .iter()
            .map(|w| (w.name.clone(), w.blocks.clone()))
            .collect()
    }

    #[test]
    fn they_round_trip_as_a_workout_files_workouts() {
        let workouts = sample_workouts(40);
        let set = encode_workouts(&workouts).expect("fits");
        let Unpacked::Workouts(file) = received(&set) else {
            panic!("workouts alone");
        };
        let read: Vec<_> = file
            .workouts
            .into_iter()
            .map(|w| (w.name, w.blocks.expect("importable")))
            .collect();
        assert_eq!(read, named(&workouts));
    }

    #[test]
    fn everything_still_reads_as_everything() {
        let workouts = sample_workouts(3);
        let set = encode(&Settings::default(), &workouts).expect("fits");
        let Unpacked::Everything(data) = received(&set) else {
            panic!("everything");
        };
        assert_eq!(data.workouts, workouts);
        assert_eq!(data.scope, Scope::SettingsAndWorkouts);
    }

    #[test]
    fn they_carry_no_settings_and_no_ids() {
        let workouts = sample_workouts(5);
        let alone = payload::binary_workouts(&workouts);
        let block = codec::workouts_block(&workouts);
        // The version byte, then the workouts block less the 16 bytes of each id.
        assert_eq!(alone.len(), 1 + block.len() - 16 * workouts.len());
        assert_eq!(alone[0], VERSION_WORKOUTS);
        let everything = payload::binary(&Settings::default(), &workouts);
        assert_eq!(everything[0], VERSION);
        assert!(alone.len() < everything.len() - 16 * workouts.len());
    }

    #[test]
    fn one_workout_is_one_code() {
        let set = encode_workouts(&sample_workouts(1)).expect("fits");
        assert_eq!(set.links.len(), 1);
    }

    #[test]
    fn no_workout_makes_no_code() {
        assert_eq!(encode_workouts(&[]), Err(TooMuch::Empty));
    }

    #[test]
    fn more_than_the_cap_is_refused_with_the_count() {
        let Err(TooMuch::Codes(n)) = encode_workouts(&sample_workouts(1500)) else {
            panic!("too much");
        };
        assert!(n > MAX_CODES, "{n}");
    }

    /// Release 0.2.1 reads a link of version `1` (its `link::VERSION`), collects the parts,
    /// inflates them and hands the bytes to its `codec::decode`, which refuses any first byte
    /// but `1` with `CodecError::Version` before it reads anything else. The link reader and
    /// [`codec::decode_everything`] here are that code unchanged; what 0.2.1 shows is
    /// `"The data cannot be imported: {why}."` (its `driver::read_codes`).
    #[test]
    fn release_0_2_1_refuses_workouts_alone_as_codes_of_a_newer_version() {
        let set = encode_workouts(&sample_workouts(3)).expect("fits");
        // The link is one 0.2.1 takes: version 1, so the set is collected …
        assert!(
            set.links
                .iter()
                .all(|l| l.expose().starts_with("fennecpace://data?1")),
        );
        let parts: Vec<Part> = set
            .links
            .iter()
            .map(|l| Part::parse(l.expose()).expect("a link 0.2.1 reads"))
            .collect();
        let Taken::Complete(bytes) = collect_all(&mut Collector::default(), parts) else {
            panic!("complete");
        };
        // … and its data starts with the byte 0.2.1 refuses on.
        let inflated = inflate(&bytes).expect("inflates");
        assert_eq!(inflated[0], 2);
        let refused = codec::decode_everything(&inflated);
        assert_eq!(refused, Err(CodecError::Version(2)));
        let shown = format!(
            "The data cannot be imported: {}.",
            UnpackError::Unreadable(refused.expect_err("refused").to_string())
        );
        assert_eq!(
            shown,
            "The data cannot be imported: the codes come from a newer FennecPace (data \
             version 2); update the app on this device first."
        );
        // Never read as everything: not even a prefix of it is taken.
        assert_eq!(codec::decode_everything(&[2]), Err(CodecError::Version(2)));
    }

    #[test]
    fn a_cut_or_changed_set_of_workouts_is_refused_never_a_panic() {
        let bytes = payload::binary_workouts(&sample_workouts(2));
        for end in 0..bytes.len() {
            assert!(codec::decode(&bytes[..end]).is_err(), "cut at {end}");
        }
        for at in 0..bytes.len() {
            for value in [0x00, 0x01, 0x02, 0x7f, 0x80, 0xff] {
                let mut changed = bytes.clone();
                changed[at] = value;
                let _ = codec::decode(&changed);
            }
        }
    }

    #[test]
    fn garbage_after_the_marker_is_refused_with_its_reason() {
        let broken = |bytes: &[u8]| match codec::decode(bytes) {
            Err(CodecError::Broken(why)) => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(broken(&[2]), "it ends too early");
        assert_eq!(broken(&[2, 0]), "a set of workouts without a workout");
        assert_eq!(broken(&[2, 5, 0]), "a count larger than the data");
        let mut longer = payload::binary_workouts(&sample_workouts(1));
        longer.push(0);
        assert_eq!(broken(&longer), "bytes after the end");
        let one = payload::binary_workouts(&sample_workouts(1));
        assert!(matches!(codec::decode(&one), Ok(DataSet::Workouts(w)) if w.len() == 1));
        // Packed garbage with the marker is no data set either.
        let packed = deflate(&[2, 0xff, 0xff, 0xff]).expect("packed");
        assert!(matches!(unpack(&packed), Err(UnpackError::Unreadable(_))));
    }

    #[test]
    fn each_workout_is_checked_as_a_files_and_a_bad_one_does_not_refuse_the_rest() {
        let good = sample_workouts(1).remove(0);
        let named_pace = Workout {
            name: "Named".to_owned(),
            blocks: vec![Block::Step(Step::new(
                StepKind::Work,
                StepEnd::Time(Duration::from_secs(60)),
                Target::Named(PaceId::from_u128(9)),
            ))],
            ..good.clone()
        };
        let long_name = Workout {
            name: "x".repeat(200),
            ..good.clone()
        };
        let empty = Workout {
            name: "Empty".to_owned(),
            blocks: Vec::new(),
            ..good.clone()
        };
        let set = encode_workouts(&[good.clone(), named_pace, long_name, empty]).expect("fits");
        let Unpacked::Workouts(file) = received(&set) else {
            panic!("workouts alone");
        };
        assert_eq!(file.workouts[0].blocks, Ok(good.blocks));
        assert!(
            file.workouts[1]
                .blocks
                .as_ref()
                .is_err_and(|e| e.contains("named pace"))
        );
        assert!(file.workouts[2].blocks.is_err());
        assert!(file.workouts[2].name.chars().count() <= 60, "shown cut");
        assert_eq!(file.workouts[3].blocks, Err("it has no steps".to_owned()));
    }
}
