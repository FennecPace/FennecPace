//! Headless test of a workout file import: the real window, binding and driver thread.
//! "Import workouts" lists the workout files of the folder; the chosen file's workouts are
//! listed in the import sheet, all ticked; one is unticked, one renamed; "Import" adds exactly
//! the ticked ones under their names, after the user's own workout, which stays as it was.
//! Then a recorded run (`.gpx`): it is imported at its pace per km.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fennecpace::backup::pick::DataFolders;
use fennecpace::ui::{AppWindow, WorkoutShare, Workouts};
use fennecpace::{Options, attach, persist, workout_file};
use fennecpace_core::units::{Pace, Speed};
use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target, Workout, WorkoutId};
use slint::{ComponentHandle, Model};
use support::temp_dir;

const LIMIT: Duration = Duration::from_secs(30);

fn workout(id: u128, name: &str, centi_kmh: u16) -> Workout {
    Workout {
        id: WorkoutId::from_u128(id),
        name: name.to_owned(),
        blocks: vec![Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Time(Duration::from_secs(300)),
            Target::Speed(Speed::from_centi_kmh(centi_kmh)),
        ))],
    }
}

/// Where the file `name` stands in the chooser.
fn file_at(share: &WorkoutShare<'_>, name: &str) -> i32 {
    let at = share.get_choose_files().iter().position(|f| f.name == name);
    i32::try_from(at.expect("listed")).expect("a short list")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Start,
    Listed,
    Reviewing,
    Confirmed,
    RunListed,
    RunReviewing,
    RunConfirmed,
    Done,
}

/// 1.5 km due north with a point every 10 m: the first km at 5:00 /km, the rest at 6:40 /km.
fn recorded_run() -> String {
    let mut points = String::new();
    for i in 0..=150_u32 {
        let at = i * 3 + i.saturating_sub(100);
        let _ = write!(
            points,
            "<trkpt lat=\"{}\" lon=\"8\"><time>2026-05-01T08:{:02}:{:02}Z</time></trkpt>",
            47.0 + f64::from(i * 10) / 111_195.08,
            at / 60,
            at % 60
        );
    }
    format!("<gpx><trk><name>Morning run</name><trkseg>{points}</trkseg></trk></gpx>")
}

#[test]
fn ticked_workouts_are_added_under_their_names() {
    let dir = temp_dir("workout-import");
    let folder = dir.join("Documents");
    std::fs::create_dir_all(&folder).expect("folder");
    let own = workout(0x100, "Hills", 900);
    persist::workouts::save(
        &dir.join(persist::workouts::FILE_NAME),
        std::slice::from_ref(&own),
    )
    .expect("own workouts");
    let a = workout(1, "Intervals", 1400);
    let b = workout(2, "Hills", 1000);
    let c = workout(3, "Long run", 950);
    let bytes = workout_file::export(&[&a, &b, &c]).expect("file");
    std::fs::write(folder.join("from-coach.fpworkouts"), bytes).expect("written");
    std::fs::write(folder.join("run.gpx"), recorded_run()).expect("written");
    let picker = DataFolders::new(vec![folder.clone()]).expect("a folder");

    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let controller = attach(
        &window,
        Options {
            import_from: Some(Arc::new(picker)),
            ..support::options(&dir)
        },
    )
    .expect("controller");
    window.show().expect("shown");

    let stage = Rc::new(RefCell::new(Stage::Start));
    let seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let stage = Rc::clone(&stage);
        let seen = Rc::clone(&seen);
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(50),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let share = w.global::<WorkoutShare>();
                let list = w.global::<Workouts>();
                let mut current = stage.borrow_mut();
                let next = match *current {
                    Stage::Start if share.get_enabled() && list.get_workouts().row_count() == 1 => {
                        share.invoke_import();
                        Some(Stage::Listed)
                    }
                    Stage::Listed if share.get_choose_open() => {
                        share.invoke_choose(file_at(&share, "from-coach.fpworkouts"));
                        Some(Stage::Reviewing)
                    }
                    Stage::Reviewing if share.get_review_open() => {
                        let rows = share.get_rows();
                        seen.borrow_mut().push(
                            rows.iter()
                                .map(|r| format!("{}{}", if r.ticked { "+" } else { "-" }, r.name))
                                .collect::<Vec<_>>()
                                .join(", "),
                        );
                        share.invoke_set_ticked(2, false);
                        share.invoke_rename(0, "Coach intervals".into());
                        Some(Stage::Confirmed)
                    }
                    Stage::Confirmed
                        if share
                            .get_rows()
                            .row_data(0)
                            .is_some_and(|r| r.name == "Coach intervals")
                            && share.get_can_confirm() =>
                    {
                        seen.borrow_mut().push(share.get_confirm_text().to_string());
                        share.invoke_confirm();
                        Some(Stage::RunListed)
                    }
                    Stage::RunListed
                        if !share.get_review_open()
                            && !share.get_busy()
                            && list.get_workouts().row_count() == 3 =>
                    {
                        if share.get_choose_open() {
                            share.invoke_choose(file_at(&share, "run.gpx"));
                            Some(Stage::RunReviewing)
                        } else {
                            share.invoke_import();
                            None
                        }
                    }
                    Stage::RunReviewing if share.get_review_open() => {
                        assert_eq!(share.get_route_pace(), 0);
                        let row = share.get_rows().row_data(0).expect("a row");
                        seen.borrow_mut().push(row.note.to_string());
                        share.invoke_choose_route_pace(2);
                        Some(Stage::RunConfirmed)
                    }
                    Stage::RunConfirmed if share.get_route_pace() == 2 => {
                        share.invoke_confirm();
                        Some(Stage::Done)
                    }
                    _ => None,
                };
                if let Some(next) = next {
                    *current = next;
                }
                let finished = *current == Stage::Done
                    && !share.get_review_open()
                    && list.get_workouts().row_count() == 4;
                if finished || started.elapsed() > LIMIT {
                    seen.borrow_mut().push(
                        list.get_workouts()
                            .iter()
                            .map(|w| w.name.to_string())
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }
    slint::run_event_loop_until_quit().expect("event loop");
    drop(timer);
    controller.shut_down();

    assert_eq!(*stage.borrow(), Stage::Done, "{:?}", seen.borrow());
    assert_eq!(
        *seen.borrow(),
        [
            "+Intervals, +Hills #2, +Long run".to_owned(),
            "Import 2 workouts".to_owned(),
            "Recorded at 5:33 /km on average, without pauses.".to_owned(),
            "Hills, Coach intervals, Hills #2, Morning run".to_owned(),
        ]
    );
    // The user's own workout is stored as it was, the two new ones after it.
    let stored = match persist::workouts::load(&dir.join(persist::workouts::FILE_NAME)) {
        persist::workouts::Loaded::Read(list) => list,
        other => panic!("{other:?}"),
    };
    assert_eq!(stored.len(), 4);
    assert_eq!(stored[0], own);
    assert_eq!(stored[1].blocks, a.blocks);
    assert_eq!(stored[2].blocks, b.blocks);
    let targets: Vec<Target> = stored[3]
        .blocks
        .iter()
        .flat_map(Block::steps)
        .map(|s| s.target)
        .collect();
    let pace = |s| Target::Pace(Pace::from_secs_per_km(s));
    assert_eq!(targets, [pace(300), pace(400)]);
}
