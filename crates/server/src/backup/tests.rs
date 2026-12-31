#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace_sync::protocol::{DeviceInfo, Key, Register, Write as Change, WriteRequest, kind};

use super::*;

const PASS: &str = "backup passphrase";
const NOW: u64 = 1_800_000_000_000;

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("fennecpace-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("folder");
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A server's folder with one account and a workout bigger than a part; its token.
fn filled(dir: &Path) -> (Store, String) {
    tls::identity(dir).expect("certificate");
    let mut store = Store::open(&dir.join(DATABASE)).expect("store");
    let request = Register {
        invite: String::new(),
        username: "ada".to_owned(),
        password: "Two bananas & 1 kiwi".to_owned(),
        device: DeviceInfo {
            name: "desktop".to_owned(),
            platform: "linux".to_owned(),
            install: None,
        },
    };
    let token = store
        .register(&request, true, NOW)
        .expect("ada")
        .session
        .token;
    let who = store.signed(&token, NOW).expect("signed in");
    // Does not get smaller by compression.
    let noise: String = (0..PART as u64)
        .map(|n| keys::sha256(&n.to_be_bytes())[0])
        .flat_map(|b| [b >> 4, b & 15])
        .map(|d| char::from(b'a' + d))
        .collect();
    let request = WriteRequest {
        epoch: store.account_epoch(&who).expect("epoch"),
        writes: vec![Change {
            key: Key::new(kind::WORKOUT, "w1"),
            base_rev: 0,
            changed_ms: 1,
            body: Some(noise),
        }],
    };
    store.write(&who, &request, NOW).expect("written");
    (store, token)
}

#[test]
fn a_new_machine_takes_over_from_a_backup() {
    let (old, new) = (Folder::new("backup-old"), Folder::new("backup-new"));
    let (store, token) = filled(&old.0);
    let file = old.0.join(file_name(NOW));
    write(&store, &old.0, PASS, &file).expect("backed up");
    assert!(!old.0.join("backup-copy.tmp").exists());
    assert!(fs::metadata(&file).expect("file").len() > PART as u64);

    restore(&file, PASS, &new.0).expect("restored");
    let back = Store::open(&new.0.join(DATABASE)).expect("store");
    // The device is still signed in, and its data opens.
    let who = back.signed(&token, NOW).expect("signed in");
    let page = back.changes(&who, 0).expect("changes");
    assert_eq!(page.records.len(), 1);
    assert_ne!(back.epoch().expect("epoch"), store.epoch().expect("epoch"));
    assert_eq!(
        tls::identity(&new.0).expect("certificate").fingerprint,
        tls::identity(&old.0).expect("certificate").fingerprint
    );
}

#[test]
fn a_restore_keeps_what_was_there() {
    let here = Folder::new("backup-keeps");
    let (store, _) = filled(&here.0);
    let file = here.0.join(file_name(NOW));
    write(&store, &here.0, PASS, &file).expect("backed up");
    store.close().expect("closed");
    restore(&file, PASS, &here.0).expect("restored");
    let before = here.0.join(format!("{DATABASE}.before-restore"));
    assert_eq!(
        Store::open(&before)
            .expect("the old one")
            .accounts()
            .expect("rows")
            .len(),
        1
    );
}

#[test]
fn a_wrong_passphrase_or_a_damaged_file_restores_nothing() {
    let (old, new) = (Folder::new("backup-bad"), Folder::new("backup-bad-new"));
    let (store, _) = filled(&old.0);
    let file = old.0.join(file_name(NOW));
    write(&store, &old.0, PASS, &file).expect("backed up");
    assert!(check(&file, "another passphrase").is_err());
    let whole = fs::read(&file).expect("read");
    let part = u32::from_be_bytes(
        whole[MAGIC.len() + 16..][..4]
            .try_into()
            .expect("four bytes"),
    ) as usize;
    let second = MAGIC.len() + 16 + 4 + part;
    let mut changed = whole.clone();
    changed[second + 10] ^= 1;
    for (what, bytes) in [
        ("empty", &[][..]),
        ("cut in a part", &whole[..whole.len() - 1]),
        ("cut between parts", &whole[..second]),
        ("changed", &changed[..]),
    ] {
        fs::write(&file, bytes).expect("written");
        assert!(check(&file, PASS).is_err(), "{what}");
        assert!(restore(&file, PASS, &new.0).is_err(), "{what}");
        assert!(!new.0.join(DATABASE).exists(), "{what}");
    }
}

#[test]
fn a_file_name_is_its_time_in_utc() {
    for (ms, name) in [
        (0, "19700101-000000"),
        (951_782_400_000, "20000229-000000"),
        (1_798_761_599_999, "20261231-235959"),
        (NOW, "20270115-080000"),
    ] {
        assert_eq!(file_name(ms), format!("{PREFIX}{name}{SUFFIX}"));
    }
    assert_eq!(stamp(&file_name(NOW)), Some("20270115-080000"));
    for other in ["notes.txt", "fennecpace-server-x.fpbackup"] {
        assert_eq!(stamp(other), None);
    }
}

#[test]
fn a_year_of_nights_leaves_days_weeks_and_months() {
    const DAY: u64 = 86_400_000;
    // Every night, removing what is superseded each time, as the server does.
    let mut names: Vec<String> = vec!["notes.txt".to_owned()];
    for night in 0..400 {
        names.push(file_name(NOW + night * DAY));
        let gone = superseded(&names, Keep::default());
        names.retain(|name| !gone.contains(name));
    }
    assert!(names.contains(&"notes.txt".to_owned()));
    let stamps: Vec<&str> = names.iter().filter_map(|n| stamp(n)).collect();
    // The last seven nights.
    for night in 393..400 {
        let name = file_name(NOW + night * DAY);
        assert!(names.contains(&name), "{name}");
    }
    let months: std::collections::BTreeSet<&str> = stamps.iter().map(|s| &s[..6]).collect();
    assert_eq!(months.len(), 12, "{stamps:?}");
    assert!((19..=23).contains(&stamps.len()), "{stamps:?}");
}

#[test]
fn the_newest_stays_even_if_nothing_is_to_be_kept() {
    let none = Keep {
        days: 0,
        weeks: 0,
        months: 0,
    };
    let names = [file_name(0), file_name(NOW)];
    assert_eq!(superseded(&names, none), [file_name(0)]);
}
