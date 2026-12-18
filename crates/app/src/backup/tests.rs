#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::time::Duration;

use fennecpace_core::session::{Correction, Lap, LapTrigger, RunId, Sample};
use fennecpace_core::units::{Distance, Incline, Speed};
use fennecpace_core::workout::model::WorkoutId;

use super::*;
use crate::model::history::{MAX_RUNS, Pause, RunInfo};
use crate::model::saved::Learned;
use crate::model::types::{FoundKind, Units};
use crate::persist::FILE_NAME;

/// A fresh directory under the system temp dir.
fn temp_dir() -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("fennecpace-backup-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// 2026-12-09 07:30:15 UTC.
const START: u64 = 1_796_801_415_000;

fn run(n: u128, offset_s: u64, secs: u64) -> StoredRun {
    let start = UnixMillis(START + offset_s * 1000);
    StoredRun {
        info: RunInfo {
            plan: None,
            imported: false,
            id: RunId::from_u128(n),
            start,
            utc_offset: Some(UtcOffset::UTC),
            end: UnixMillis(start.0 + secs * 1000 + 3000),
            name: format!("Run {n}"),
            workout: None,
            simulated: n.is_multiple_of(2),
            moving_time: Duration::from_secs(secs),
            paused_time: Duration::from_secs(3),
            distance: Distance::from_metres(u32::try_from(secs * 3).expect("fits")),
            correction: Correction::NONE,
            ascent_m: None,
            kcal: Some(12),
            link_lost: Duration::ZERO,
            max_speed: Speed::from_centi_kmh(1100),
            max_incline: None,
            avg_hr: Some(150),
            max_hr: Some(170),
            laps: vec![Lap {
                index: 0,
                trigger: LapTrigger::End,
                start: Duration::ZERO,
                time: Duration::from_secs(secs),
                distance: Distance::from_metres(u32::try_from(secs * 3).expect("fits")),
            }],
            pauses: Some(vec![Pause {
                at: Duration::ZERO,
                length: Duration::from_secs(3),
            }]),
        },
        samples: (1..=secs)
            .map(|t| Sample {
                time: Duration::from_secs(t),
                speed: Speed::from_centi_kmh(1100),
                incline: None,
                distance: Distance::from_metres(u32::try_from(t * 3).expect("fits")),
                heart_rate: Some(150),
            })
            .collect(),
    }
}

fn device(id: &str, name: &str, last_used: u64) -> SavedDevice {
    SavedDevice {
        id: id.to_owned(),
        kind: FoundKind::Treadmill,
        name: name.to_owned(),
        last_used: UnixMillis(last_used),
        learned: Learned::default(),
    }
}

fn workout(n: u128, name: &str) -> Workout {
    Workout {
        id: WorkoutId::from_u128(0x100 + n),
        name: name.to_owned(),
        blocks: Vec::new(),
    }
}

/// A store in a fresh config dir.
fn store() -> (PathBuf, Store) {
    let dir = temp_dir();
    let mut store = Store::new(Some(dir.join(FILE_NAME)));
    let _ = store.runs().load_index();
    (dir, store)
}

/// Every file under `dir` with its content, sorted, for "nothing changed".
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).expect("readable").flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let bytes = fs::read(&path).expect("readable");
                out.push((path, bytes));
            }
        }
    }
    out.sort();
    out
}

/// What the driver and the model do with a file: check it, and only if it passes apply it
/// and store settings, workouts and merged devices.
fn import(store: &mut Store, text: &str) -> Result<Imported, String> {
    let data = parse(text)?;
    let imported = apply(store, data)?;
    store.save(&imported.settings).expect("settings");
    store.save_workouts(&imported.workouts).expect("workouts");
    let (existing, _) = store.load_devices();
    let merged = merge_devices(existing.list(), &imported.devices);
    store.save_devices(merged.list()).expect("devices");
    Ok(imported)
}

fn text(file: &Exported) -> String {
    String::from_utf8(file.bytes.clone()).expect("utf-8")
}

/// A data file of a store with two runs, custom settings, two workouts and two devices.
fn full_export() -> (
    Settings,
    Vec<Workout>,
    Vec<SavedDevice>,
    Vec<StoredRun>,
    String,
) {
    let (_, mut from) = store();
    let settings = Settings {
        units: Units::Imperial,
        cap_speed: 1500,
        ramp_rate: 50,
        hr_sensor: Some("AA:BB".to_owned()),
        voice_messages: crate::model::voice::VoiceMessages {
            treadmill_changes: true,
            ..crate::model::voice::VoiceMessages::default()
        },
        // The one switch of each feature, away from its default.
        voice_cues: true,
        keep_screen_on: false,
        foot_pod: true,
        heart_rate_sensors: true,
        heart_rate_zones: false,
        record_logs: true,
        ramp_lead: true,
        features: vec!["simulated-treadmill".to_owned(), "run-log".to_owned()],
        features_off: vec!["machine-check".to_owned()],
        ..Settings::default()
    };
    let workouts = vec![workout(1, "Hills"), workout(2, "Easy «30»")];
    let devices = vec![device("tm-1", "Treadmill", 20), device("hr-1", "Strap", 10)];
    let runs = vec![run(1, 0, 60), run(2, 3600, 30)];
    for r in &runs {
        from.runs().save(r).expect("saved");
    }
    let file = export(
        &settings,
        &workouts,
        &devices,
        from.runs(),
        UnixMillis(START),
    )
    .expect("exported");
    assert_eq!(file.runs, 2);
    assert_eq!(file.unreadable, 0);
    (settings, workouts, devices, runs, text(&file))
}

#[test]
fn file_name_follows_the_time_in_local_time() {
    let utc = Some(UtcOffset::UTC);
    assert_eq!(
        file_name(UnixMillis(START), utc),
        "fennecpace-data-20261209-073015.json"
    );
    assert_eq!(
        file_name(UnixMillis(0), utc),
        "fennecpace-data-19700101-000000.json"
    );
    assert_eq!(
        file_name(UnixMillis(START), UtcOffset::from_seconds(14 * 3600)),
        "fennecpace-data-20261209-213015.json"
    );
    assert_eq!(
        file_name(UnixMillis(START), None),
        "fennecpace-data-20261209-073015Z.json"
    );
}

#[test]
fn the_file_is_versioned_and_holds_every_part() {
    let (_, _, _, _, text) = full_export();
    assert!(
        text.starts_with(
            "{\"format\":\"fennecpace-data\",\"version\":1,\"exported-ms\":1796801415000,"
        ),
        "{}",
        &text[..120]
    );
    let value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(value["app-version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["settings"]["cap-speed"], 1500);
    assert_eq!(
        value["settings"]["voice-messages"]["treadmill-changes"],
        true
    );
    assert_eq!(value["workouts"]["version"], 1);
    assert_eq!(value["devices"]["devices"][0]["id"], "tm-1");
    let runs = value["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 2);
    assert_eq!(
        runs[0]["id"], "00000000000000000000000000000002",
        "newest first"
    );
}

#[test]
fn export_then_import_on_a_fresh_config_dir_gives_the_same_state() {
    let (settings, workouts, devices, runs, text) = full_export();
    let (dir, mut to) = store();
    let imported = import(&mut to, &text).expect("imported");
    assert_eq!(imported.runs_in_file, 2);
    assert_eq!(imported.runs_added, 2);
    assert!(
        !dir.join("settings.json.before-import").exists(),
        "no settings file before: no backup"
    );
    let mut again = Store::new(Some(dir.join(FILE_NAME)));
    assert_eq!(again.load().0, settings);
    assert_eq!(again.load_workouts().0, workouts);
    assert_eq!(again.load_devices().0.list(), devices);
    let (list, report) = again.runs().load_index();
    assert!(report.problems.is_empty());
    assert_eq!(list.len(), 2);
    for r in &runs {
        assert_eq!(again.runs().load_run(r.info.id).as_ref(), Some(r));
    }
}

#[test]
fn an_empty_store_exports_and_imports() {
    let (_, mut from) = store();
    let file = export(
        &Settings::default(),
        &[],
        &[],
        from.runs(),
        UnixMillis(START),
    )
    .expect("exported");
    assert_eq!(file.runs, 0);
    let text = text(&file);
    assert!(text.ends_with(",\"runs\":[]}"), "{text}");
    let data = parse(&text).expect("valid");
    assert_eq!(data.settings, Settings::default());
    assert!(data.workouts.is_empty() && data.devices.list().is_empty() && data.runs.is_empty());
    let (_, mut to) = store();
    let imported = import(&mut to, &text).expect("imported");
    assert_eq!((imported.runs_in_file, imported.runs_added), (0, 0));
}

#[test]
fn a_newer_version_is_refused() {
    let (_, _, _, _, text) = full_export();
    let newer = text.replacen("\"version\":1,", "\"version\":2,", 1);
    let error = parse(&newer).expect_err("newer");
    assert!(error.contains("newer FennecPace (version 2)"), "{error}");
    let zero = text.replacen("\"version\":1,", "\"version\":0,", 1);
    assert!(parse(&zero).is_err());
    // A part from a newer version of its own file.
    let workouts = text.replacen(
        "\"workouts\":{\n  \"version\": 1",
        "\"workouts\":{\n  \"version\": 9",
        1,
    );
    assert_ne!(workouts, text, "the workouts part was found");
    let error = parse(&workouts).expect_err("newer part");
    assert!(error.contains("workouts come from a newer"), "{error}");
}

#[test]
fn not_a_data_file_is_refused() {
    for (text, what) in [
        ("", "empty"),
        ("not json", "not JSON"),
        ("[]", "not an object"),
        (
            "{\"format\":\"something-else\",\"version\":1}",
            "other format",
        ),
        ("{\"version\":1}", "no format"),
        ("{\"format\":\"fennecpace-data\",\"version\":1}", "no parts"),
    ] {
        assert!(parse(text).is_err(), "{what}");
    }
}

#[test]
fn a_truncated_file_is_refused_and_changes_nothing() {
    let (_, _, _, _, text) = full_export();
    let (dir, mut to) = store();
    to.save(&Settings::default()).expect("settings");
    let before = snapshot(&dir);
    for cut in [1, text.len() / 3, text.len() / 2, text.len() - 1] {
        let error = import(&mut to, &text[..cut]).expect_err("truncated");
        assert!(!error.is_empty());
    }
    assert_eq!(snapshot(&dir), before);
}

#[test]
fn one_bad_run_refuses_the_whole_file_and_changes_nothing() {
    let (_, _, _, _, text) = full_export();
    // The second run (the older one) gets a correction of zero, which no run file may have.
    let at = text.rfind("\"numerator\":1,").expect("second run");
    let bad = format!(
        "{}\"numerator\":0,{}",
        &text[..at],
        &text[at + "\"numerator\":1,".len()..]
    );
    let (dir, mut to) = store();
    to.save(&Settings::default()).expect("settings");
    to.runs().save(&run(9, 0, 5)).expect("run");
    let before = snapshot(&dir);
    let error = import(&mut to, &bad).expect_err("bad run");
    assert!(error.starts_with("run 2 of 2:"), "{error}");
    assert_eq!(snapshot(&dir), before, "nothing changed");
}

#[test]
fn the_same_run_twice_in_the_file_is_refused() {
    let (_, _, _, _, text) = full_export();
    let value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let first = value["runs"][0].to_string();
    let doubled = text.replacen("\"runs\":[", &format!("\"runs\":[{first},"), 1);
    let error = parse(&doubled).expect_err("twice");
    assert!(error.contains("twice"), "{error}");
}

#[test]
fn out_of_range_caps_are_clamped_exactly_as_at_load() {
    let raw = r#"{"cap-speed":65535,"cap-incline":-32768,"ramp-rate":0,"auto-lap-custom-m":0}"#;
    let text = format!(
        "{{\"format\":\"fennecpace-data\",\"version\":1,\"settings\":{raw},\
         \"workouts\":{{\"version\":1,\"workouts\":[]}},\
         \"devices\":{{\"version\":1,\"devices\":[]}},\"runs\":[]}}"
    );
    let data = parse(&text).expect("valid");
    // The settings file with the same content, loaded as at start.
    let path = temp_dir().join(FILE_NAME);
    fs::write(&path, raw).expect("written");
    let persist::Loaded::Read(at_start) = persist::load(&path) else {
        panic!("readable");
    };
    assert_eq!(data.settings, at_start);
    assert_eq!(data.settings.cap_speed, 2500);
    assert_eq!(data.settings.cap_incline, 0);
    assert_eq!(data.settings.ramp_rate, 10);
    let fast = text.replace("\"ramp-rate\":0", "\"ramp-rate\":65535");
    assert_eq!(parse(&fast).expect("valid").settings.ramp_rate, 300);
}

#[test]
fn devices_are_merged_by_id_and_the_file_wins() {
    let existing = [device("a", "old name", 5), device("b", "kept", 4)];
    let imported = [device("a", "new name", 1), device("c", "added", 9)];
    let merged = merge_devices(&existing, &imported);
    let names: Vec<(&str, &str)> = merged
        .list()
        .iter()
        .map(|d| (d.id.as_str(), d.name.as_str()))
        .collect();
    assert_eq!(names, [("c", "added"), ("b", "kept"), ("a", "new name")]);
    assert!(merge_devices(&[], &[]).list().is_empty());
}

#[test]
fn runs_are_merged_by_id_and_existing_ones_are_kept() {
    let (_, _, _, _, text) = full_export();
    let (dir, mut to) = store();
    let mut mine = run(1, 0, 60);
    mine.info.name = "Mine".to_owned();
    to.runs().save(&mine).expect("saved");
    let imported = import(&mut to, &text).expect("imported");
    assert_eq!(imported.runs_in_file, 2);
    assert_eq!(imported.runs_added, 1, "run 1 was there");
    let mut again = Store::new(Some(dir.join(FILE_NAME)));
    let (list, _) = again.runs().load_index();
    assert_eq!(list.len(), 2, "no duplicates");
    assert_eq!(
        again
            .runs()
            .load_run(RunId::from_u128(1))
            .map(|r| r.info.name),
        Some("Mine".to_owned()),
        "the stored run is kept"
    );
    // Importing the same file again adds nothing.
    assert_eq!(import(&mut again, &text).expect("again").runs_added, 0);
    assert_eq!(again.runs().len(), 2);
}

#[test]
fn the_run_bound_applies_to_imported_runs() {
    let (_, mut to) = store();
    for n in 0..MAX_RUNS {
        to.runs()
            .save(&run(1000 + n as u128, 10_000 + n as u64, 1))
            .expect("saved");
    }
    // One run older than every stored one, one newer.
    let (_, mut from) = store();
    from.runs().save(&run(1, 0, 1)).expect("saved");
    from.runs().save(&run(2, 99_999, 1)).expect("saved");
    let file = export(
        &Settings::default(),
        &[],
        &[],
        from.runs(),
        UnixMillis(START),
    )
    .expect("exported");
    let imported = import(&mut to, &text(&file)).expect("imported");
    assert_eq!(imported.runs_in_file, 2);
    assert_eq!(imported.runs_added, 1, "the older one is beyond the bound");
    assert_eq!(to.runs().len(), MAX_RUNS);
    assert!(to.runs().contains(RunId::from_u128(2)));
    assert!(!to.runs().contains(RunId::from_u128(1)));
    assert!(
        !to.runs().contains(RunId::from_u128(1000)),
        "the oldest stored run made room"
    );
}

#[test]
fn the_previous_settings_file_is_kept_as_a_backup() {
    let (_, _, _, _, text) = full_export();
    let (dir, mut to) = store();
    let mine = Settings {
        cap_speed: 900,
        ..Settings::default()
    };
    to.save(&mine).expect("settings");
    let before = fs::read_to_string(dir.join(FILE_NAME)).expect("settings file");
    import(&mut to, &text).expect("imported");
    assert_eq!(
        fs::read_to_string(dir.join("settings.json.before-import")).expect("backup"),
        before
    );
    assert_eq!(to.load().0.cap_speed, 1500, "replaced");
    assert_eq!(
        before_import_path(Path::new("/x/settings.json")),
        Path::new("/x/settings.json.before-import")
    );
}

#[test]
fn an_unreadable_stored_run_is_left_out_of_the_export_and_counted() {
    let (dir, mut from) = store();
    from.runs().save(&run(1, 0, 5)).expect("saved");
    from.runs().save(&run(2, 60, 5)).expect("saved");
    // The newer run's file is damaged after the list was read.
    let newest = dir.join("runs").join(format!(
        "{}.json",
        runs::base_name(UnixMillis(START + 60_000), Some(UtcOffset::UTC))
    ));
    fs::write(&newest, "{").expect("damaged");
    let file = export(
        &Settings::default(),
        &[],
        &[],
        from.runs(),
        UnixMillis(START),
    )
    .expect("exported");
    assert_eq!((file.runs, file.unreadable), (1, 1));
    assert_eq!(parse(&text(&file)).expect("valid").runs.len(), 1);
}

#[test]
fn every_data_file_is_listed_and_others_are_ignored() {
    let a = temp_dir();
    let b = temp_dir();
    assert_eq!(list_data_files(&[a.clone(), b.clone()]), Vec::new());
    assert_eq!(list_data_files(&[]), Vec::new());
    fs::write(a.join("fennecpace-data-20261201-000000.json"), "{}").expect("written");
    fs::write(a.join("notes.json"), "{}").expect("written");
    fs::write(a.join("fennecpace-check-20261231-000000.json"), "{}").expect("written");
    fs::create_dir(a.join("fennecpace-data-dir.json")).expect("dir");
    fs::write(b.join("fennecpace-data-20261101-000000Z.json"), "{ }").expect("written");
    let mut found = list_data_files(&[a.clone(), b.clone(), a.join("missing")]);
    found.sort_by(|x, y| x.path.cmp(&y.path));
    let mut expected = vec![
        (a.join("fennecpace-data-20261201-000000.json"), 2),
        (b.join("fennecpace-data-20261101-000000Z.json"), 3),
    ];
    expected.sort();
    assert_eq!(
        found
            .iter()
            .map(|f| (f.path.clone(), f.bytes))
            .collect::<Vec<_>>(),
        expected
    );
    assert!(found.iter().all(|f| f.modified.is_some()));
}

#[test]
fn read_refuses_a_missing_file() {
    assert!(read(&temp_dir().join("fennecpace-data-x.json")).is_err());
}

#[test]
fn counts_read_as_words() {
    assert_eq!(counts(12, 3, 48), "12 workouts, 3 devices, 48 runs");
    assert_eq!(counts(1, 1, 1), "1 workout, 1 device, 1 run");
    assert_eq!(counts(0, 0, 0), "0 workouts, 0 devices, 0 runs");
}

#[test]
fn five_hundred_hour_runs_stay_under_sixty_megabytes() {
    // A realistic hour: speed and distance change, incline reported, heart rate in the 150s.
    let mut hour = run(1, 0, 3600);
    for (i, s) in hour.samples.iter_mut().enumerate() {
        let i = u16::try_from(i).expect("fits");
        s.speed = Speed::from_centi_kmh(950 + i % 300);
        s.incline = Some(Incline::from_deci_percent(
            i16::try_from(i % 80).expect("fits"),
        ));
        s.heart_rate = Some(140 + i % 40);
    }
    let one = runs::to_text(&hour).expect("text").len();
    let total = one * MAX_RUNS;
    assert!(
        total < 60_000_000,
        "{one} bytes per run, {total} for {MAX_RUNS}"
    );
    assert!(
        total > 30_000_000,
        "the estimate is not an empty run: {total}"
    );
}

// --- picking the file ----------------------------------------------------------------------

mod picking {
    use super::*;
    use crate::backup::pick::{DataFolders, ImportPicker, Picked, PickedFile, open};

    /// The picker's answer, as the driver receives it.
    fn answer(picker: &dyn ImportPicker) -> Picked {
        let (tx, rx) = std::sync::mpsc::channel();
        picker.pick(Box::new(move |picked| tx.send(picked).expect("listening")));
        rx.recv_timeout(Duration::from_secs(1)).expect("answered")
    }

    fn copy_of(dir: &Path, text: &str) -> PickedFile {
        let path = dir.join("import.json");
        fs::write(&path, text).expect("written");
        PickedFile {
            path,
            name: "My backup.json".to_owned(),
            copy: true,
        }
    }

    #[test]
    fn a_picked_copy_is_checked_exactly_like_the_desktop_file() {
        let (_, _, _, _, text) = full_export();
        let desktop = temp_dir();
        fs::write(desktop.join("fennecpace-data-20261209-073015.json"), &text).expect("written");
        let picker = DataFolders::new(vec![desktop.clone()]).expect("a folder");
        // The desktop lists the file; the one chosen is opened by its path.
        let listing = picker.list().expect("a chooser");
        let [chosen] = listing.files.as_slice() else {
            panic!("one file");
        };
        let from_desktop = open(
            Picked::File(PickedFile {
                path: chosen.path.clone(),
                name: chosen.path.display().to_string(),
                copy: false,
            }),
            picker.max_bytes(),
        )
        .expect("not cancelled");
        let phone = temp_dir();
        let from_phone =
            open(Picked::File(copy_of(&phone, &text)), MAX_IMPORT_BYTES).expect("not cancelled");
        let (desktop_name, desktop_data) = from_desktop.expect("valid");
        let (phone_name, phone_data) = from_phone.expect("valid");
        assert_eq!(phone_data, desktop_data);
        assert_eq!(phone_data, parse(&text).expect("valid"));
        assert_eq!(phone_name, "My backup.json");
        assert!(desktop_name.ends_with("fennecpace-data-20261209-073015.json"));
        // The copy is gone once read; the desktop file stays where it is.
        assert!(!phone.join("import.json").exists());
        assert!(
            desktop
                .join("fennecpace-data-20261209-073015.json")
                .exists()
        );
    }

    #[test]
    fn a_picked_copy_that_fails_the_check_is_refused_with_its_name_and_removed() {
        let (_, _, _, _, text) = full_export();
        let dir = temp_dir();
        let truncated = &text[..text.len() / 2];
        let result =
            open(Picked::File(copy_of(&dir, truncated)), MAX_IMPORT_BYTES).expect("not cancelled");
        let why = result.expect_err("refused");
        assert!(
            why.starts_with("My backup.json cannot be imported: this is not a FennecPace data"),
            "{why}"
        );
        assert!(!dir.join("import.json").exists());
    }

    #[test]
    fn a_cancelled_pick_gives_nothing() {
        assert_eq!(open(Picked::Cancelled, MAX_IMPORT_BYTES), None);
    }

    #[test]
    fn a_failed_pick_gives_the_pickers_reason() {
        assert_eq!(
            open(
                Picked::Failed("My backup.json cannot be imported: gone".to_owned()),
                MAX_IMPORT_BYTES
            ),
            Some(Err("My backup.json cannot be imported: gone".to_owned()))
        );
    }

    #[test]
    fn an_unreadable_picked_file_is_an_error() {
        let dir = temp_dir();
        let result = open(
            Picked::File(PickedFile {
                path: dir.join("missing.json"),
                name: "Gone.json".to_owned(),
                copy: true,
            }),
            MAX_IMPORT_BYTES,
        )
        .expect("not cancelled");
        assert!(
            result
                .expect_err("refused")
                .starts_with("Gone.json cannot be imported: ")
        );
    }

    #[test]
    fn a_file_of_exactly_the_limit_is_read_and_one_byte_more_is_refused() {
        let (_, _, _, _, text) = full_export();
        let size = u64::try_from(text.len()).expect("fits");
        let dir = temp_dir();
        let at_limit = open(Picked::File(copy_of(&dir, &text)), size).expect("not cancelled");
        assert!(at_limit.is_ok());
        let over = open(Picked::File(copy_of(&dir, &text)), size - 1).expect("not cancelled");
        let why = over.expect_err("refused");
        assert!(
            why.starts_with("My backup.json cannot be imported: the file is too big"),
            "{why}"
        );
        // Refused before reading, and still removed.
        assert!(!dir.join("import.json").exists());
    }

    #[test]
    fn a_file_that_is_not_a_copy_is_never_removed() {
        let dir = temp_dir();
        let path = dir.join("notes.json");
        fs::write(&path, "{}").expect("written");
        let result = open(
            Picked::File(PickedFile {
                path: path.clone(),
                name: "notes.json".to_owned(),
                copy: false,
            }),
            MAX_IMPORT_BYTES,
        )
        .expect("not cancelled");
        assert!(result.is_err());
        assert!(path.exists());
    }

    #[test]
    fn the_desktop_picker_lists_for_the_apps_chooser_and_never_picks_by_itself() {
        let (_, _, _, _, text) = full_export();
        let dir = temp_dir();
        let picker = DataFolders::new(vec![dir.clone()]).expect("a folder");
        assert_eq!(
            picker.list(),
            Some(crate::backup::pick::Listing {
                files: Vec::new(),
                folders: vec![dir.clone()],
            })
        );
        fs::write(dir.join("fennecpace-data-20261209-073015.json"), &text).expect("written");
        assert_eq!(picker.list().map(|l| l.files.len()), Some(1));
        // Its `pick` is not used; it takes nothing on its own.
        assert_eq!(answer(&picker), Picked::Cancelled);
        assert_eq!(
            picker.hint(),
            "Choose a data file from your documents or downloads folder."
        );
    }

    #[test]
    fn a_file_gone_between_the_list_and_the_choice_is_refused_with_its_reason() {
        let (_, _, _, _, text) = full_export();
        let dir = temp_dir();
        let path = dir.join("fennecpace-data-20261209-073015.json");
        fs::write(&path, &text).expect("written");
        let picker = DataFolders::new(vec![dir.clone()]).expect("a folder");
        let listing = picker.list().expect("a chooser");
        fs::remove_file(&path).expect("removed");
        let chosen = &listing.files[0];
        let why = open(
            Picked::File(PickedFile {
                path: chosen.path.clone(),
                name: chosen.path.display().to_string(),
                copy: false,
            }),
            picker.max_bytes(),
        )
        .expect("not cancelled")
        .expect_err("refused");
        assert!(
            why.starts_with(&format!("{} cannot be imported: ", path.display())),
            "{why}"
        );
    }

    #[test]
    fn without_folders_there_is_no_desktop_picker() {
        assert!(DataFolders::new(Vec::new()).is_none());
    }

    #[test]
    fn the_dialog_picker_answers_from_its_thread_and_falls_back_to_the_chooser() {
        use crate::backup::pick::{DIALOG_HINT, SystemDialog};
        fn no_dialog() -> Picked {
            Picked::Unavailable("no portal".to_owned())
        }
        let (_, _, _, _, text) = full_export();
        let dir = temp_dir();
        fs::write(dir.join("fennecpace-data-20261209-073015.json"), &text).expect("written");
        let picker = SystemDialog::with_dialog(vec![dir.clone()], no_dialog).expect("a folder");
        assert_eq!(answer(&picker), Picked::Unavailable("no portal".to_owned()));
        // The dialog is the picker; the chooser only stands in for it.
        assert_eq!(picker.list(), None);
        assert_eq!(picker.fallback().map(|l| l.files.len()), Some(1));
        assert_eq!(picker.hint(), DIALOG_HINT);
        assert!(SystemDialog::with_dialog(Vec::new(), no_dialog).is_none());
        // A picker without a chooser fails the import with the reason.
        assert_eq!(
            open(
                Picked::Unavailable("no portal".to_owned()),
                MAX_IMPORT_BYTES
            ),
            Some(Err("No file dialog could be opened: no portal".to_owned()))
        );
    }
}

#[test]
fn the_exported_settings_carry_the_switches_and_their_version() {
    let (_, _, _, _, text) = full_export();
    let value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let settings = &value["settings"];
    assert_eq!(settings["version"], 3);
    assert_eq!(settings["ramp-lead"], true);
    assert_eq!(settings["heart-rate-sensors"], true);
    assert_eq!(settings["heart-rate-zones"], false);
    assert_eq!(settings["voice-cues"], true);
    assert_eq!(settings["keep-screen-on"], false);
    assert_eq!(settings["foot-pod"], true);
    assert_eq!(
        settings["features"],
        serde_json::json!(["simulated-treadmill", "run-log"])
    );
    assert_eq!(
        settings["features-off"],
        serde_json::json!(["machine-check"])
    );
}

#[test]
fn an_older_data_file_is_migrated_on_import() {
    let (_, _, _, _, text) = full_export();
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    // Settings as an older build wrote them: no version, the flags next to the settings.
    value["settings"] = serde_json::json!({
        "voice-cues": true,
        "keep-screen-on": true,
        "features": ["voice-cues", "simulated-treadmill"],
        "features-off": ["keep-screen-on", "heart-rate-zones"],
    });
    let file = parse(&value.to_string()).expect("parsed");
    let settings = file.settings;
    assert_eq!(settings.version, 3);
    assert!(!settings.record_logs, "its flag was off");
    assert!(settings.voice_cues);
    assert!(!settings.keep_screen_on);
    assert!(settings.heart_rate_sensors);
    assert!(!settings.heart_rate_zones);
    assert_eq!(settings.features, ["simulated-treadmill"]);
    assert!(settings.features_off.is_empty());
}

#[test]
fn the_safety_notice_agreement_stays_on_this_device() {
    let (_, mut from) = store();
    let settings = Settings {
        safety_notice: crate::model::safety_notice::VERSION,
        ..Settings::default()
    };
    let file = export(&settings, &[], &[], from.runs(), UnixMillis(START)).expect("exported");
    let data = parse(&text(&file)).expect("parsed");
    assert_eq!(data.settings.safety_notice, 0, "not in the file");
}

/// Phone transfer: settings, zones and workouts go through the codes (pack, cut into codes,
/// links, collected in any order, checked, unpacked) and the import that follows replaces them
/// while the receiver's runs and saved devices stay exactly as they were.
#[test]
fn codes_carry_settings_zones_and_workouts_and_leave_runs_and_devices_alone() {
    use crate::model::pace_zones::PaceZones;
    use crate::transfer::collect::{Collector, Taken};
    use crate::transfer::link::Part;
    use fennecpace_core::units::Pace;

    // The sender: its own settings with pace zones and heart-rate zones, and workouts.
    let (mut settings, _, _, _, _) = full_export();
    let mut zones = PaceZones::default();
    zones.rename(3, "Comfortably hard");
    zones.set_fast(3, 330);
    zones
        .set_threshold_pace(Some(Pace::from_secs_per_km(265)))
        .expect("in range");
    *settings.pace_zones = zones.clone();
    settings.hr_zones.max = 187;
    settings.cap_speed = 30_000; // Out of range: clamped on arrival.
    let workouts = crate::transfer::tests::sample_workouts(80);
    let set = crate::transfer::encode(&settings, &workouts).expect("fits in codes");
    assert!(set.links.len() >= 2, "{} codes", set.links.len());

    // The receiver: runs and saved devices of its own.
    let (dir, mut to) = store();
    let own_runs = [run(7, 0, 60), run(8, 7200, 30)];
    for r in &own_runs {
        to.runs().save(r).expect("saved");
    }
    let own_devices = vec![device("tm-9", "Mine", 5)];
    to.save_devices(&own_devices).expect("saved");
    let runs_dir = dir.join(crate::persist::runs::DIR_NAME);
    let runs_before = snapshot(&runs_dir);
    let devices_path = dir.join(crate::persist::devices::FILE_NAME);
    let devices_before = fs::read(&devices_path).expect("devices file");

    // Scanned last code first.
    let mut collector = Collector::default();
    let mut complete = None;
    for link in set.links.iter().rev() {
        let part = Part::parse(link.expose()).expect("a link");
        if let Taken::Complete(bytes) = collector.take(part) {
            complete = Some(bytes);
        }
    }
    let data = crate::transfer::payload::unpack(&complete.expect("complete"))
        .expect("readable")
        .into_everything()
        .expect("everything");
    assert_eq!(data.scope, Scope::SettingsAndWorkouts);
    assert_eq!(data.workouts, workouts);
    assert_eq!(*data.settings.pace_zones, zones);
    assert_eq!(data.settings.hr_zones.max, 187);
    assert_eq!(
        data.settings.cap_speed,
        crate::model::settings::CAP_SPEED_RANGE.1
    );
    assert_eq!(data.settings.hr_sensor, None, "a device of the sender");
    assert_eq!(data.settings.units, settings.units);
    assert!(data.runs.is_empty() && data.devices.list().is_empty());

    let imported = apply(&mut to, data).expect("applied");
    assert_eq!(imported.scope, Scope::SettingsAndWorkouts);
    assert_eq!((imported.runs_in_file, imported.runs_added), (0, 0));
    assert!(imported.devices.is_empty());
    assert_eq!(snapshot(&runs_dir), runs_before, "runs untouched");
    assert_eq!(
        fs::read(&devices_path).expect("devices file"),
        devices_before
    );
}

/// Whatever a set of codes claims, a partial import adds no run and no device.
#[test]
fn a_partial_import_ignores_runs_and_devices_it_might_carry() {
    let (_, _, _, _, text) = full_export();
    let mut data = parse(&text).expect("valid");
    assert!(!data.runs.is_empty() && !data.devices.list().is_empty());
    data.scope = Scope::SettingsAndWorkouts;
    let (dir, mut to) = store();
    to.runs().save(&run(9, 0, 30)).expect("saved");
    let runs_dir = dir.join(crate::persist::runs::DIR_NAME);
    let before = snapshot(&runs_dir);
    let imported = apply(&mut to, data).expect("applied");
    assert_eq!((imported.runs_in_file, imported.runs_added), (0, 0));
    assert!(imported.devices.is_empty());
    assert_eq!(snapshot(&runs_dir), before);
}

#[test]
fn pace_zones_and_zone_steps_travel_with_the_data_file() {
    use crate::model::pace_zones::PaceZones;
    use fennecpace_core::units::Pace;
    use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target};
    let mut zones = PaceZones::default();
    zones.rename(3, "Comfortably hard");
    zones.set_fast(3, 330);
    let own = zones.add().expect("room");
    zones.rename(own, "Marathon");
    zones
        .set_threshold_pace(Some(Pace::from_secs_per_km(265)))
        .expect("in range");
    zones.set_threshold_hr(Some(176));
    let (own_ref, _) = zones.get(own).expect("there");
    let settings = Settings {
        pace_zones: Box::new(zones.clone()),
        ..Settings::default()
    };
    let step = |target| {
        Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Time(Duration::from_secs(600)),
            target,
        ))
    };
    let workouts = vec![Workout {
        id: WorkoutId::from_u128(0x200),
        name: "Zones".to_owned(),
        blocks: vec![
            step(Target::Zone {
                zone: fennecpace_core::workout::zones::ZoneRef::Builtin(
                    fennecpace_core::workout::zones::ZoneKey::Tempo,
                ),
                speed: Speed::from_centi_kmh(960),
            }),
            step(Target::Zone {
                zone: own_ref,
                speed: zones.speed_of(own_ref).expect("a speed"),
            }),
        ],
    }];
    let (_, mut from) = store();
    let file = export(&settings, &workouts, &[], from.runs(), UnixMillis(START)).expect("exported");
    let (dir, mut to) = store();
    let imported = import(&mut to, &text(&file)).expect("imported");
    assert_eq!(*imported.settings.pace_zones, zones);
    assert_eq!(imported.workouts, workouts);
    let mut again = Store::new(Some(dir.join(FILE_NAME)));
    assert_eq!(*again.load().0.pace_zones, zones);
    assert_eq!(again.load_workouts().0, workouts);
}
