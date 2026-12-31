#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace_core::units::Speed;
use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target};
use fennecpace_core::workout::zones::{ZoneKey, ZoneRef};

use super::*;
use crate::model::types::{FoundKind, Units};

fn workout(id: u128, name: &str) -> Workout {
    Workout {
        id: WorkoutId::from_u128(id),
        name: name.to_owned(),
        blocks: Vec::new(),
    }
}

fn names(list: &[Workout]) -> Vec<(u128, &str)> {
    list.iter()
        .map(|w| (w.id.as_u128(), w.name.as_str()))
        .collect()
}

#[test]
fn each_side_keeps_its_own_changes() {
    let base = [workout(1, "one"), workout(2, "two"), workout(3, "three")];
    // Here: 1 renamed, 3 deleted, 4 new. There: 2 renamed, 5 new.
    let mine = [workout(1, "ONE"), workout(2, "two"), workout(4, "four")];
    let theirs = [
        workout(1, "one"),
        workout(2, "TWO"),
        workout(3, "three"),
        workout(5, "five"),
    ];
    assert_eq!(
        names(&workouts(&base, &mine, &theirs)),
        [(1, "ONE"), (2, "TWO"), (4, "four"), (5, "five")]
    );
}

#[test]
fn a_workout_changed_twice_or_with_the_same_new_id_is_kept_twice() {
    let base = [workout(1, "one")];
    let mine = [workout(1, "here"), workout(2, "new here")];
    let theirs = [workout(1, "there"), workout(2, "new there")];
    let merged = workouts(&base, &mine, &theirs);
    assert_eq!(names(&merged)[..2], [(1, "here"), (2, "new here")]);
    // The copies have ids of their own.
    let copies: Vec<&str> = merged[2..].iter().map(|w| w.name.as_str()).collect();
    assert_eq!(copies, ["there (other window)", "new there (other window)"]);
    let ids: std::collections::HashSet<_> = merged.iter().map(|w| w.id).collect();
    assert_eq!(ids.len(), 4);
    // The same change on both sides is one workout.
    assert_eq!(workouts(&base, &mine, &mine), mine);
}

#[test]
fn a_deletion_wins_over_nothing_but_an_untouched_workout() {
    let base = [workout(1, "one"), workout(2, "two")];
    // Deleted here, changed there.
    let theirs = [workout(1, "changed"), workout(2, "two")];
    assert_eq!(names(&workouts(&base, &[], &theirs)), [(1, "changed")]);
    // Deleted there: 1 was changed here, 2 was not.
    let mine = [workout(1, "changed"), workout(2, "two")];
    assert_eq!(names(&workouts(&base, &mine, &[])), [(1, "changed")]);
}

#[test]
fn a_copy_gets_a_free_id_and_a_name_within_the_limit() {
    let long = "x".repeat(MAX_NAME_CHARS);
    let merged = workouts(
        &[],
        &[workout(u128::MAX, "here"), workout(0, "zero")],
        &[workout(u128::MAX, &long)],
    );
    assert_eq!(merged.len(), 3);
    assert!(merged[..2].iter().all(|w| w.id != merged[2].id));
    assert_eq!(merged[2].name.chars().count(), MAX_NAME_CHARS);
    assert!(merged[2].name.ends_with(COPY));
}

#[test]
fn the_speed_of_a_pace_zone_is_no_change_of_the_workout() {
    let zoned = |name: &str, centi| Workout {
        blocks: vec![Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Open,
            Target::Zone {
                zone: ZoneRef::Builtin(ZoneKey::Easy),
                speed: Speed::from_centi_kmh(centi),
            },
        ))],
        ..workout(1, name)
    };
    let base = [zoned("run", 900)];
    // The zone moved in the other window; the workout was renamed here.
    let mine = [zoned("renamed", 900)];
    assert_eq!(workouts(&base, &mine, &[zoned("run", 950)]), mine);
    // The zone moved here and nothing else happened: the new speed is written.
    let mine = [zoned("run", 950)];
    assert_eq!(workouts(&base, &mine, &base), mine);
}

fn saved(id: &str, at: u64) -> SavedDevice {
    SavedDevice {
        id: id.to_owned(),
        kind: FoundKind::Treadmill,
        name: format!("Device {id}"),
        last_used: UnixMillis(at),
        learned: Learned::default(),
    }
}

#[test]
fn what_each_window_learned_about_a_device_is_kept() {
    let base = [saved("a", 1), saved("b", 1), saved("c", 1)];
    let mut mine = vec![saved("a", 5), saved("c", 1)];
    mine[0].learned.control = Some(true);
    let mut theirs = vec![saved("a", 9), saved("b", 1), saved("d", 2)];
    theirs[0].learned.location = Some(1);
    let merged = devices(&base, &mine, &theirs);
    // b was forgotten here, c there.
    let ids: Vec<&str> = merged.list().iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, ["a", "d"]);
    let a = merged.get("a").expect("kept");
    assert_eq!(a.last_used, UnixMillis(9));
    assert_eq!(a.learned.control, Some(true));
    assert_eq!(a.learned.location, Some(1));
}

#[test]
fn a_device_forgotten_here_and_used_there_since_stays() {
    let base = [saved("a", 1)];
    assert!(devices(&base, &[], &[saved("a", 2)]).get("a").is_some());
    assert!(devices(&base, &[saved("a", 2)], &[]).get("a").is_some());
}

#[test]
fn settings_merge_key_by_key_and_the_last_change_of_one_key_wins() {
    let base = Settings::default();
    let mut mine = Settings {
        cap_speed: 900,
        ramp_rate: 150,
        ..base.clone()
    };
    mine.pace_zones.set_threshold_hr(Some(170));
    let mut theirs = Settings {
        units: Units::Imperial,
        cap_speed: 1400,
        ..base.clone()
    };
    theirs.pace_zones.rename(0, "Stroll");
    let merged = settings(&base, &mine, &theirs).expect("merged");
    assert_eq!(merged.cap_speed, 900, "changed here last");
    assert_eq!(merged.ramp_rate, 150);
    assert_eq!(merged.units, Units::Imperial);
    assert_eq!(merged.pace_zones.threshold_hr(), Some(170));
    assert_eq!(
        merged.pace_zones.get(0).map(|(_, z)| z.name.as_str()),
        Some("Stroll")
    );
    assert_eq!(settings(&base, &base, &theirs).expect("merged"), theirs);
}

#[test]
fn features_switched_in_two_windows_are_both_switched() {
    let with = |keys: &[&str]| Settings {
        features: keys.iter().map(|k| (*k).to_owned()).collect(),
        ..Settings::default()
    };
    let merged = settings(
        &with(&["x", "y"]),
        &with(&["y", "here"]),
        &with(&["x", "y", "there"]),
    )
    .expect("merged");
    assert_eq!(merged.features, ["y", "there", "here"]);
}
