//! A workout file handed to the app from outside ("Open with", "Share"): the platform's copy
//! goes in as [`ShareIntent::Opened`], the driver's own read and check run on it (the rig
//! performs `OpenWorkoutFile` with `driver::share::open`), and what comes out is the import
//! sheet, a notice, and the copy removed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use fennecpace_core::units::Speed;
use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target, Workout, WorkoutId};
use fennecpace_sim::SimConfig;

use super::{Rig, last_toast, running_free};
use crate::backup::pick::{Picked, PickedFile};
use crate::model::view::ToastTone;
use crate::model::workout_share::{BUSY, REFUSED, SWITCHED_OFF, ShareIntent};
use crate::model::{Command, UiIntent};
use crate::workout_file::{self, MAX_FILE_BYTES};

/// A fresh folder of its own for one test: the platform's copies go there.
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-model-open-with-{tag}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch folder");
    dir
}

fn workout(name: &str) -> Workout {
    Workout {
        id: WorkoutId::from_u128(7),
        name: name.to_owned(),
        blocks: vec![Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Time(Duration::from_secs(300)),
            Target::Speed(Speed::from_centi_kmh(1000)),
        ))],
    }
}

/// A valid workout file with one workout, "Hills".
fn file_bytes() -> Vec<u8> {
    workout_file::export(&[&workout("Hills")]).expect("file")
}

/// The platform's copy of a document named `name`, holding `bytes`.
fn copy(dir: &Path, stored_as: &str, name: &str, bytes: &[u8]) -> (PathBuf, Picked) {
    let path = dir.join(stored_as);
    std::fs::write(&path, bytes).expect("copy written");
    let picked = Picked::File(PickedFile {
        path: path.clone(),
        name: name.to_owned(),
        copy: true,
    });
    (path, picked)
}

fn opened(rig: &mut Rig, picked: Picked) {
    rig.ui(UiIntent::WorkoutShare(ShareIntent::Opened(picked)));
}

fn not_imported(why: &str) -> (String, String, ToastTone) {
    (
        "Workouts not imported".to_owned(),
        why.to_owned(),
        ToastTone::Warning,
    )
}

fn reads(rig: &Rig, from: usize) -> usize {
    rig.commands[from..]
        .iter()
        .filter(|c| matches!(c, Command::OpenWorkoutFile { .. }))
        .count()
}

fn stores(rig: &Rig) -> bool {
    rig.commands
        .iter()
        .any(|c| matches!(c, Command::SaveWorkouts(_)))
}

#[test]
fn an_opened_file_shows_the_import_sheet_and_only_the_confirmation_stores_it() {
    let dir = scratch("sheet");
    let mut rig = Rig::new(SimConfig::full_control());
    let (path, picked) = copy(&dir, "1.fpworkouts", "from-coach.fpworkouts", &file_bytes());
    opened(&mut rig, picked);
    let view = rig.view().share;
    assert!(view.review_open);
    assert!(view.review_text.starts_with("From from-coach.fpworkouts."));
    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.rows[0].name, "Hills");
    assert!(!path.exists(), "the copy is removed once read");
    assert!(!stores(&rig), "nothing stored before the confirmation");
    rig.ui(UiIntent::WorkoutShare(ShareIntent::Confirm));
    let Some(Command::SaveWorkouts(stored)) = rig.commands.last().cloned() else {
        panic!("stored on confirmation");
    };
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "Hills");
}

#[test]
fn an_opened_file_of_exactly_the_size_limit_is_read() {
    let dir = scratch("limit");
    let mut bytes = file_bytes();
    // JSON allows whitespace after the value: the same file, padded to the limit.
    bytes.resize(usize::try_from(MAX_FILE_BYTES).expect("fits"), b' ');
    let mut rig = Rig::new(SimConfig::full_control());
    let (path, picked) = copy(&dir, "1.fpworkouts", "big.fpworkouts", &bytes);
    opened(&mut rig, picked);
    assert!(rig.view().share.review_open);
    assert!(!path.exists());
}

#[test]
fn an_opened_file_one_byte_over_the_limit_is_refused_with_the_picker_s_text() {
    let dir = scratch("over");
    let mut bytes = file_bytes();
    bytes.resize(usize::try_from(MAX_FILE_BYTES + 1).expect("fits"), b' ');
    let mut rig = Rig::new(SimConfig::full_control());
    let (path, picked) = copy(&dir, "1.fpworkouts", "big.fpworkouts", &bytes);
    opened(&mut rig, picked);
    assert!(!rig.view().share.review_open);
    assert_eq!(
        last_toast(&rig),
        not_imported(
            "big.fpworkouts cannot be imported: the file is too big for a workout file \
             (1025 kB; at most 1024 kB)"
        )
    );
    assert!(!path.exists());
    assert!(
        rig.view().share.enabled && !rig.view().share.busy,
        "free again"
    );
}

#[test]
fn an_empty_opened_file_is_refused() {
    let dir = scratch("empty");
    let mut rig = Rig::new(SimConfig::full_control());
    let (path, picked) = copy(&dir, "1.fpworkouts", "empty.fpworkouts", b"");
    opened(&mut rig, picked);
    assert!(!rig.view().share.review_open);
    assert_eq!(
        last_toast(&rig),
        not_imported("empty.fpworkouts cannot be imported: the file is empty")
    );
    assert!(!path.exists());
}

#[test]
fn a_name_without_the_extension_is_not_read() {
    let dir = scratch("name");
    let mut rig = Rig::new(SimConfig::full_control());
    let before = rig.commands.len();
    // A valid workout file under another name: the name decides, the content is not read.
    let (path, picked) = copy(&dir, "1.fpworkouts", "plan.json", &file_bytes());
    opened(&mut rig, picked);
    assert_eq!(reads(&rig, before), 0);
    assert!(!rig.view().share.review_open);
    assert_eq!(
        last_toast(&rig),
        not_imported(
            "plan.json cannot be imported: this is not a FennecPace workout file (its name \
             does not end in .fpworkouts)."
        )
    );
    assert!(!path.exists(), "the copy is let go");
    // The platform did not copy it at all: no path, the name only.
    opened(
        &mut rig,
        Picked::File(PickedFile {
            path: PathBuf::new(),
            name: String::new(),
            copy: true,
        }),
    );
    assert_eq!(reads(&rig, before), 0);
    assert_eq!(
        last_toast(&rig),
        not_imported(
            "The file cannot be imported: this is not a FennecPace workout file (its name \
             does not end in .fpworkouts)."
        )
    );
}

#[test]
fn a_second_file_while_the_first_is_open_is_refused_and_the_first_stays() {
    let dir = scratch("second");
    let mut rig = Rig::new(SimConfig::full_control());
    let (_, first) = copy(&dir, "1.fpworkouts", "first.fpworkouts", &file_bytes());
    opened(&mut rig, first);
    assert!(rig.view().share.review_open);
    let before = rig.commands.len();
    let (second_path, second) = copy(&dir, "2.fpworkouts", "second.fpworkouts", &file_bytes());
    opened(&mut rig, second);
    assert_eq!(reads(&rig, before), 0);
    assert_eq!(last_toast(&rig), not_imported(BUSY));
    let view = rig.view().share;
    assert!(view.review_open);
    assert!(
        view.review_text.starts_with("From first.fpworkouts."),
        "the first file's sheet stays"
    );
    assert!(!second_path.exists(), "the second copy is let go");
}

#[test]
fn a_file_over_the_summary_of_a_run_is_not_read() {
    let dir = scratch("summary");
    let mut rig = running_free();
    rig.ui(UiIntent::Stop);
    rig.advance(Duration::from_secs(20));
    assert!(rig.view().run.finished.visible);
    let before = rig.commands.len();
    let (_, picked) = copy(&dir, "1.fpworkouts", "from-coach.fpworkouts", &file_bytes());
    opened(&mut rig, picked);
    assert_eq!(reads(&rig, before), 0);
    assert_eq!(last_toast(&rig), not_imported(REFUSED));
}

#[test]
fn a_file_during_a_run_is_not_read_and_the_run_screen_stays_as_it_was() {
    let dir = scratch("run");
    let mut rig = running_free();
    let run_before = rig.view().run;
    let writes = rig.write_count();
    let before = rig.commands.len();
    let (path, picked) = copy(&dir, "1.fpworkouts", "from-coach.fpworkouts", &file_bytes());
    opened(&mut rig, picked);
    assert_eq!(reads(&rig, before), 0, "nothing is read during a run");
    assert_eq!(rig.write_count(), writes, "nothing reaches the treadmill");
    assert_eq!(rig.view().run, run_before);
    assert!(!rig.view().share.review_open && !rig.view().share.busy);
    assert_eq!(last_toast(&rig), not_imported(REFUSED));
    assert!(!path.exists());
}

#[test]
fn a_file_with_workout_files_switched_off_is_not_read() {
    let dir = scratch("off");
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::SetFeature("workout-sharing".to_owned(), false));
    let before = rig.commands.len();
    let (path, picked) = copy(&dir, "1.fpworkouts", "a.fpworkouts", &file_bytes());
    opened(&mut rig, picked);
    assert_eq!(reads(&rig, before), 0);
    assert_eq!(last_toast(&rig), not_imported(SWITCHED_OFF));
    assert!(!path.exists());
}

#[test]
fn a_copy_the_platform_could_not_make_is_reported_in_its_words() {
    let mut rig = Rig::new(SimConfig::full_control());
    let before = rig.commands.len();
    opened(
        &mut rig,
        Picked::Failed(
            "big.fpworkouts cannot be imported: the file is too big (more than 128 MB)".to_owned(),
        ),
    );
    assert_eq!(reads(&rig, before), 0);
    assert_eq!(
        last_toast(&rig),
        not_imported("big.fpworkouts cannot be imported: the file is too big (more than 128 MB)")
    );
    assert!(rig.view().share.enabled && !rig.view().share.busy);
}

/// The rig answers a read of a file that is no copy with what the test prepared: here the
/// driver's own read of `picked`, done now.
fn driver_reads(rig: &mut Rig, picked: &Picked) {
    rig.workout_pick = Some(crate::driver::share::open(picked.clone()));
}

/// The user's own file, opened on the desktop (`fennecpace <path>`): never a copy.
fn users_file(dir: &Path, file_name: &str, bytes: &[u8]) -> (PathBuf, Picked) {
    let path = dir.join(file_name);
    std::fs::write(&path, bytes).expect("file written");
    let picked = Picked::File(PickedFile {
        path: path.clone(),
        name: path.display().to_string(),
        copy: false,
    });
    (path, picked)
}

#[test]
fn the_users_own_file_is_read_and_stays_where_it_is() {
    let dir = scratch("own-read");
    let mut rig = Rig::new(SimConfig::full_control());
    let (path, picked) = users_file(&dir, "plan.fpworkouts", &file_bytes());
    driver_reads(&mut rig, &picked);
    opened(&mut rig, picked);
    let view = rig.view().share;
    assert!(view.review_open, "{:?}", last_toast(&rig));
    let from = format!("From {}.", path.display());
    assert!(view.review_text.starts_with(&from));
    assert!(path.exists(), "the user's file is never removed");
    rig.ui(UiIntent::WorkoutShare(ShareIntent::Confirm));
    assert!(stores(&rig));
    assert!(path.exists());
}

#[test]
fn the_users_own_file_stays_after_every_refusal() {
    let dir = scratch("own-refused");
    let (path, _) = users_file(&dir, "plan.fpworkouts", &file_bytes());
    let (wrong, _) = users_file(&dir, "plan.json", &file_bytes());
    let mut big = file_bytes();
    big.resize(usize::try_from(MAX_FILE_BYTES + 1).expect("fits"), b' ');
    let (too_big, _) = users_file(&dir, "big.fpworkouts", &big);
    let own = |path: &Path| {
        Picked::File(PickedFile {
            path: path.to_path_buf(),
            name: path.display().to_string(),
            copy: false,
        })
    };
    let refusals: Vec<(&str, Rig, &Path)> = vec![
        ("during a run", running_free(), &path),
        (
            "switched off",
            {
                let mut rig = Rig::new(SimConfig::full_control());
                rig.ui(UiIntent::SetFeature("workout-sharing".to_owned(), false));
                rig
            },
            &path,
        ),
        (
            "busy",
            {
                let mut rig = Rig::new(SimConfig::full_control());
                let (_, first) = copy(&dir, "first.fpworkouts", "first.fpworkouts", &file_bytes());
                opened(&mut rig, first);
                rig
            },
            &path,
        ),
        ("wrong name", Rig::new(SimConfig::full_control()), &wrong),
        ("too big", Rig::new(SimConfig::full_control()), &too_big),
    ];
    for (why, mut rig, file) in refusals {
        driver_reads(&mut rig, &own(file));
        opened(&mut rig, own(file));
        assert_eq!(
            last_toast(&rig).0,
            "Workouts not imported",
            "{why}: {:?}",
            last_toast(&rig)
        );
        assert!(
            !rig.commands
                .iter()
                .any(|c| matches!(c, Command::DiscardWorkoutFile(p) if p == file)),
            "{why}: no removal asked"
        );
        assert!(file.exists(), "{why}: the user's file stays");
    }
}
