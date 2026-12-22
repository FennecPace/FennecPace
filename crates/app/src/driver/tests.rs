//! The driver loop with a run store that fails for a while.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use super::*;
use crate::model::settings::Settings;
use crate::model::workout_share::ShareIntent;
use crate::persist::runs;

#[derive(Debug)]
struct NoExport;

impl ReportExporter for NoExport {
    fn export(&self, _: &str, _: &str) -> Result<String, String> {
        Err("not in this test".to_owned())
    }
}

/// A run as another device's file holds it.
const RUN: &str = r#"{"version":1,"id":"0000018c2b3a40000000000000000001",
"start-ms":1796774400000,"utc-offset-s":3600,"end-ms":1796774403000,"kind":"free-run",
"name":"Free run","simulated":false,
"totals":{"elapsed-ms":3000,"moving-ms":3000,"paused-ms":0,"distance-m":9,
"avg-speed-centi-kmh":1080,"max-speed-centi-kmh":1100,"link-lost-ms":0},
"correction":{"numerator":1,"denominator":1},"laps":[],"pauses":[],
"series-columns":["time-ms","speed-centi-kmh","incline-deci-percent","distance-m","heart-rate-bpm"],
"series":[[1000,1100,null,3,null],[2000,1100,null,6,null],[3000,1100,null,9,null]]}"#;

fn wait_for(titles: &Receiver<String>, wanted: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if titles.recv_timeout(left).expect("the toast in time") == wanted {
            return;
        }
    }
}

fn run_files(dir: &Path) -> usize {
    runs::Runs::new(Some(dir.to_owned())).load_index().0.len()
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fennecpace-driver-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn a_run_that_could_not_be_saved_is_saved_once_the_store_works_again() {
    let dir = temp_dir();
    let file = dir.join("coach.fprun");
    std::fs::write(&file, RUN).expect("written");
    // A file where the folder of the runs should be: no run can be saved.
    let folder = dir.join(runs::DIR_NAME);
    std::fs::write(&folder, "in the way").expect("written");

    let (messages, inbox) = mpsc::unbounded_channel();
    let (seen, titles) = channel();
    let settings = dir.join("settings.json");
    let driver = std::thread::spawn(move || {
        let app = App::new(crate::model::tests::agreed(Settings::default()), None);
        let audio = Audio {
            player: Box::new(crate::sound::Silent),
            voice: crate::speech::Voice::new(Arc::new(crate::speech::NoSpeech)),
            pod: crate::foot_pod::Pod::new(Arc::new(crate::foot_pod::NoFootPod)),
        };
        let push = move |view: View| {
            for toast in view.notices.toasts {
                // The test may be done listening.
                let _ = seen.send(toast.title);
            }
        };
        run(
            app,
            Store::new(Some(settings)),
            inbox,
            push,
            audio,
            Arc::new(NoExport),
            Folders::default(),
        )
    });
    let open = ShareIntent::Opened(crate::handoff::picked(file));
    messages
        .send(Message::Ui(UiIntent::WorkoutShare(open)))
        .expect("the driver runs");
    wait_for(&titles, "Run not saved yet");
    std::fs::remove_file(&folder).expect("out of the way");
    wait_for(&titles, "Run saved");
    messages.send(Message::Quit).expect("the driver runs");
    driver.join().expect("no panic").expect("a runtime");
    assert_eq!(run_files(&folder), 1);
    let _ = std::fs::remove_dir_all(&dir);
}
