#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::*;
use crate::backup::pick::PickedFile;

/// A fresh folder of its own for one test.
fn scratch(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("fennecpace-open-with-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch folder");
    dir
}

/// A copy in `dir`, as the platform makes one for a file from outside.
fn copy(dir: &std::path::Path, name: &str) -> Picked {
    let path = dir.join(name);
    std::fs::write(&path, b"{}").expect("copy written");
    Picked::File(PickedFile {
        path,
        name: name.to_owned(),
        copy: true,
    })
}

/// A sink that keeps what it is handed.
fn recorder() -> (Sink<Picked>, Arc<Mutex<Vec<Picked>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let keep = Arc::clone(&seen);
    let sink: Sink<Picked> = Box::new(move |picked| keep.lock().expect("lock").push(picked));
    (sink, seen)
}

#[test]
fn a_file_before_the_controller_waits_and_goes_there_on_attach() {
    let dir = scratch("waits");
    let mut door = Door::new(discard);
    let first = copy(&dir, "a.fpworkouts");
    door.arrived(first.clone());
    assert!(door.waiting());
    let (sink, seen) = recorder();
    door.attach(sink);
    assert!(!door.waiting());
    assert_eq!(*seen.lock().expect("lock"), vec![first]);
    assert!(dir.join("a.fpworkouts").exists(), "the model removes it");
}

#[test]
fn a_second_file_before_the_controller_replaces_the_first_and_removes_its_copy() {
    let dir = scratch("second");
    let mut door = Door::new(discard);
    door.arrived(copy(&dir, "a.fpworkouts"));
    let second = copy(&dir, "b.fpworkouts");
    door.arrived(second.clone());
    assert!(!dir.join("a.fpworkouts").exists(), "the older copy is gone");
    assert!(dir.join("b.fpworkouts").exists());
    let (sink, seen) = recorder();
    door.attach(sink);
    assert_eq!(
        *seen.lock().expect("lock"),
        vec![second],
        "only the newer one"
    );
}

#[test]
fn a_file_after_attach_goes_straight_through() {
    let dir = scratch("straight");
    let mut door = Door::new(discard);
    let (sink, seen) = recorder();
    door.attach(sink);
    let file = copy(&dir, "a.fpworkouts");
    door.arrived(file.clone());
    door.arrived(Picked::Failed("no".to_owned()));
    assert!(!door.waiting());
    assert_eq!(
        *seen.lock().expect("lock"),
        vec![file, Picked::Failed("no".to_owned())]
    );
}

#[test]
fn detach_lets_a_waiting_file_go_and_the_next_one_waits_again() {
    let dir = scratch("detach");
    let mut door = Door::new(discard);
    let (sink, seen) = recorder();
    door.attach(sink);
    door.detach();
    door.arrived(copy(&dir, "a.fpworkouts"));
    assert!(door.waiting(), "no controller: it waits");
    assert!(seen.lock().expect("lock").is_empty());
    door.detach();
    assert!(!door.waiting());
    assert!(!dir.join("a.fpworkouts").exists(), "its copy is removed");
}

#[test]
fn discard_removes_only_a_copy() {
    let dir = scratch("discard");
    let own = dir.join("own.fpworkouts");
    std::fs::write(&own, b"{}").expect("written");
    discard(Picked::File(PickedFile {
        path: own.clone(),
        name: "own.fpworkouts".to_owned(),
        copy: false,
    }));
    assert!(own.exists(), "not a copy: left alone");
    discard(copy(&dir, "c.fpworkouts"));
    assert!(!dir.join("c.fpworkouts").exists());
}

#[test]
fn an_opener_without_a_controller_removes_the_copy() {
    let dir = scratch("gone");
    let (messages, receiver) = tokio::sync::mpsc::unbounded_channel();
    drop(receiver);
    let opener = WorkoutFileOpener { messages };
    opener.open(copy(&dir, "a.fpworkouts"));
    assert!(!dir.join("a.fpworkouts").exists());
}
