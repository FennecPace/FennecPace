#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::path::PathBuf;
use std::time::Duration;

use fennecpace_core::session::{Correction, RunId, UnixMillis};
use fennecpace_core::units::{Distance, Speed};
use fennecpace_core::workout::quick::QuickEntry;

use super::*;
use crate::backup::pick::PickedFile;
use crate::model::history::RunPlan;

fn temp_dir() -> PathBuf {
    crate::test_dir::temp_dir("run-file")
}

/// 2026-12-09 07:30:15 UTC.
const START: u64 = 1_796_801_415_000;

/// A workout run of `secs` samples with a plan that holds a repeat of repeats.
fn run(secs: u64) -> StoredRun {
    let blocks = "5:00@6:00 + 2x(3x(1:00@4:00 + 1:00@6:00) + 2:00@6:30)"
        .parse::<QuickEntry>()
        .map(|q| q.blocks)
        .unwrap_or_default();
    assert!(!blocks.is_empty());
    StoredRun {
        info: RunInfo {
            id: RunId::from_u128(7),
            start: UnixMillis(START),
            utc_offset: None,
            end: UnixMillis(START + secs * 1000),
            name: "Sets".to_owned(),
            workout: None,
            simulated: false,
            moving_time: Duration::from_secs(secs),
            paused_time: Duration::ZERO,
            distance: Distance::from_metres(u32::try_from(secs * 3).expect("fits")),
            correction: Correction::NONE,
            ascent_m: None,
            kcal: None,
            link_lost: Duration::ZERO,
            max_speed: Speed::from_centi_kmh(1000),
            max_incline: None,
            avg_hr: None,
            max_hr: None,
            laps: Vec::new(),
            pauses: Some(Vec::new()),
            plan: Some(RunPlan {
                blocks,
                steps_done: 4,
                steps: 15,
                completed: false,
            }),
            imported: false,
        },
        samples: (1..=secs)
            .map(|s| Sample {
                time: Duration::from_secs(s),
                speed: Speed::from_centi_kmh(1000),
                incline: None,
                distance: Distance::from_metres(u32::try_from(s * 3).expect("fits")),
                heart_rate: Some(140),
            })
            .collect(),
    }
}

fn text(run: &StoredRun) -> String {
    to_text(&run.info, &run.samples).expect("text")
}

fn file(dir: &std::path::Path, name: &str, contents: &str, copy: bool) -> (PathBuf, Picked) {
    let path = dir.join(name);
    std::fs::write(&path, contents).expect("written");
    let picked = Picked::File(PickedFile {
        path: path.clone(),
        name: name.to_owned(),
        copy,
    });
    (path, picked)
}

#[test]
fn the_name_rule_is_the_extension_after_a_name() {
    assert!(is_run_file_name("fennecpace-run-20261209-073015.fprun"));
    assert!(is_run_file_name("a.FPRUN"));
    assert!(is_run_file_name("a.b.fprun"));
    assert!(!is_run_file_name(".fprun"));
    assert!(!is_run_file_name("fprun"));
    assert!(!is_run_file_name("a.fprun.json"));
    assert!(!is_run_file_name(""));
}

#[test]
fn a_run_comes_back_with_its_plan_and_series_marked_as_imported() {
    let run = run(60);
    let back = parse(&text(&run)).expect("a run");
    assert!(back.info.imported);
    assert_eq!(back.info.plan, run.info.plan);
    assert_eq!(back.samples, run.samples);
    let mut same = back.info.clone();
    same.imported = false;
    assert_eq!(same, run.info);
}

#[test]
fn an_imported_run_is_written_as_a_plain_run() {
    let mut run = run(3);
    run.info.imported = true;
    assert!(!text(&run).contains("imported"));
}

#[test]
fn a_run_without_samples_round_trips() {
    let mut run = run(0);
    run.info.plan = None;
    let back = parse(&text(&run)).expect("a run");
    assert!(back.samples.is_empty());
    assert_eq!(back.info.plan, None);
}

#[test]
fn what_is_not_a_run_file_is_refused_in_plain_words() {
    for not_a_run in [
        "",
        "{}",
        "[]",
        "not json",
        "{\"version\":0}",
        "{\"version\":1}",
    ] {
        assert_eq!(
            parse(not_a_run),
            Err("it is not a FennecPace run file".to_owned()),
            "{not_a_run:?}"
        );
    }
}

#[test]
fn a_file_of_a_newer_version_asks_for_an_update() {
    let newer = text(&run(3)).replacen("\"version\":1", "\"version\":2", 1);
    let refused = parse(&newer).expect_err("refused");
    assert!(refused.contains("newer FennecPace"), "{refused}");
    assert!(refused.contains("run format 2"), "{refused}");
}

#[test]
fn a_cancelled_pick_is_nothing_and_a_failed_one_says_why() {
    assert_eq!(read(Picked::Cancelled), None);
    assert_eq!(
        read(Picked::Failed("No access.".to_owned())),
        Some(Err("No access.".to_owned()))
    );
    let unavailable = read(Picked::Unavailable("no portal".to_owned()));
    assert!(matches!(unavailable, Some(Err(why)) if why.contains("no portal")));
}

#[test]
fn a_picked_file_is_read_and_a_copy_is_removed() {
    let dir = temp_dir();
    let run = run(5);
    let (kept, picked) = file(&dir, "coach.fprun", &text(&run), false);
    assert!(matches!(read(picked), Some(Ok(r)) if r.info.id == run.info.id));
    assert!(kept.exists(), "the user's own file stays");
    let (copy, picked) = file(&dir, "copy.fprun", &text(&run), true);
    assert!(matches!(read(picked), Some(Ok(_))));
    assert!(!copy.exists(), "a copy made for the pick is removed");
    // Also when it turns out to be no run.
    let (copy, picked) = file(&dir, "notes.fprun", "hello", true);
    assert_eq!(
        read(picked),
        Some(Err(
            "notes.fprun cannot be imported: it is not a FennecPace run file.".to_owned()
        ))
    );
    assert!(!copy.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_one_byte_past_the_limit_is_refused_and_one_at_it_is_read() {
    let dir = temp_dir();
    let at = usize::try_from(MAX_BYTES).expect("fits");
    let (_, picked) = file(&dir, "big.fprun", &" ".repeat(at + 1), false);
    assert!(matches!(read(picked), Some(Err(why)) if why.contains("too big")));
    // At the limit it is read (and is then no run).
    let (_, picked) = file(&dir, "full.fprun", &" ".repeat(at), false);
    assert!(matches!(read(picked), Some(Err(why)) if why.contains("not a FennecPace run file")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_saved_again_with_a_byte_order_mark_is_read() {
    let dir = temp_dir();
    let run = run(5);
    let (_, picked) = file(
        &dir,
        "edited.fprun",
        &format!("\u{feff}{}", text(&run)),
        false,
    );
    assert!(matches!(read(picked), Some(Ok(r)) if r.info.id == run.info.id));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_file_says_so() {
    let picked = Picked::File(PickedFile {
        path: PathBuf::from("/nonexistent/fennecpace/none.fprun"),
        name: "none.fprun".to_owned(),
        copy: false,
    });
    assert!(
        matches!(read(picked), Some(Err(why)) if why.starts_with("none.fprun cannot be imported"))
    );
}
