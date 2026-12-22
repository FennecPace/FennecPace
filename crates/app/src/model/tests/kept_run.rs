//! What a run leaves behind when the app is cut off, and the machine's totals that count for it.

use fennecpace_core::session::LapTrigger;
use fennecpace_ftms::codec::treadmill_data::{ElevationGain, Energy, TreadmillData};
use fennecpace_ftms::session::Characteristic;

use super::{Rig, running_free, secs};
use crate::model::history::StoredRun;
use crate::model::settings::Settings;
use crate::model::types::{Command, Input, SimOp, UiIntent};
use crate::model::{App, KEEP_RUN_EVERY};

fn copies(rig: &Rig) -> Vec<&StoredRun> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            Command::KeepRun(run) => Some(run.as_ref()),
            _ => None,
        })
        .collect()
}

fn machine(rig: &mut Rig, data: &TreadmillData) {
    rig.input(Input::Notification {
        characteristic: Characteristic::TreadmillData.uuid(),
        value: data.encode(),
    });
}

fn totals(kcal: u16, climb: u16) -> TreadmillData {
    TreadmillData {
        instantaneous_speed: Some(800),
        energy: Some(Energy {
            total: kcal,
            per_hour: 0,
            per_minute: 0,
        }),
        elevation_gain: Some(ElevationGain {
            positive: climb,
            negative: 0,
        }),
        ..TreadmillData::default()
    }
}

#[test]
fn an_open_run_is_copied_to_the_store_and_saved_under_the_same_id() {
    let mut rig = running_free();
    rig.advance(KEEP_RUN_EVERY * 3);
    let kept = copies(&rig);
    assert!((2..=4).contains(&kept.len()), "{}", kept.len());
    let id = kept[0].info.id;
    assert!(kept.iter().all(|run| run.info.id == id));
    let last = kept.last().expect("a copy").samples.len();
    assert!(last > kept[0].samples.len());

    rig.ui(UiIntent::Stop);
    rig.advance(secs(60));
    assert_eq!(rig.stored_runs.len(), 1);
    assert_eq!(rig.stored_runs[0].info.id, id);
}

/// The step a stored run stopped in and how many of its laps are steps.
fn steps_of(run: &StoredRun) -> (u64, usize) {
    let plan = run.info.plan.as_ref().expect("a plan");
    assert!(!plan.completed);
    let laps = run.info.laps.iter();
    (
        plan.steps_done,
        laps.filter(|l| l.trigger == LapTrigger::Step).count(),
    )
}

#[test]
fn a_run_kept_or_ended_without_a_stop_names_the_step_it_was_in() {
    let mut rig = Rig::connected();
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(20));
    rig.ui(UiIntent::SkipStep);
    rig.advance(KEEP_RUN_EVERY);
    let kept = copies(&rig);
    assert_eq!(steps_of(kept.last().expect("a copy")), (2, 2));
    // The link is gone and the user ends the run from the banner: no Stop goes out.
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::EndRunAndSave);
    rig.advance(secs(1));
    assert_eq!(rig.stored_runs.len(), 1);
    assert_eq!(steps_of(&rig.stored_runs[0]), (2, 2));
    assert_eq!(
        rig.view().run.finished.detail.plan_note,
        "stopped in step 2 of 21"
    );
}

#[test]
fn energy_and_climb_count_from_the_start_of_the_run() {
    let mut rig = running_free();
    for (kcal, climb) in [(300, 1000), (340, 1150), (0xFFFF, 0xFFFF), (0, 0), (10, 50)] {
        machine(&mut rig, &totals(kcal, climb));
        rig.app
            .tick(std::time::Duration::from_millis(100), rig.app.now);
    }
    let shown = rig.view().run.telemetry;
    assert_eq!((shown.kcal, shown.climb_m), (50, 20));
}

#[test]
fn a_record_split_over_several_notifications_is_one_record() {
    let mut rig = running_free();
    let whole = totals(5, 7);
    let first = TreadmillData {
        instantaneous_speed: None,
        ..whole
    };
    let last = TreadmillData {
        instantaneous_speed: Some(900),
        ..TreadmillData::default()
    };
    machine(&mut rig, &first);
    let between = rig.app.last_data.expect("data");
    assert!(between.instantaneous_speed.is_some(), "never a speed of 0");
    machine(&mut rig, &last);
    let data = rig.app.last_data.expect("data");
    assert_eq!(data.instantaneous_speed, Some(900));
    assert_eq!(data.energy, whole.energy);
    // What the next record leaves out is not kept.
    machine(&mut rig, &last);
    assert_eq!(rig.app.last_data.expect("data").energy, None);
}

#[test]
fn a_file_that_could_not_be_read_is_told_after_the_safety_notice() {
    let mut rig = Rig::new(fennecpace_sim::SimConfig::full_control());
    rig.app = App::new(Settings::default(), None).with_startup_problem("Settings lost", "why");
    rig.advance(secs(60));
    assert!(rig.view().notices.toasts.is_empty(), "the notice covers it");
    rig.ui(UiIntent::AgreeSafetyNotice);
    rig.advance(secs(1));
    let toasts = rig.view().notices.toasts;
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].title, "Settings lost");
}
