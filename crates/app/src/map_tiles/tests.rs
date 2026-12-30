//! The map's pictures from a fake server.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::sync::mpsc;

use super::*;
use crate::test_dir::temp_dir;
use crate::test_server::{route, start};

const A: TileId = TileId {
    zoom: 16,
    x: 1,
    y: 2,
};
const B: TileId = TileId { x: 3, ..A };

fn picture(rest: &[u8]) -> Vec<u8> {
    [PNG, rest].concat()
}

fn tiles(dir: &Path, base: &str) -> MapTiles {
    let client = Client::new(Policy::from_env(Some(base)), "FennecPace/test".to_owned());
    MapTiles::with_source(dir.to_owned(), client, base.to_owned())
}

/// What is reported for `ids`, in the order of `ids`.
fn load(tiles: &MapTiles, ids: &[TileId]) -> Vec<Result<PathBuf, String>> {
    let (tx, rx) = mpsc::channel();
    tiles.load(ids.to_vec(), move |report| {
        let _ = tx.send(report);
    });
    let mut reports: Vec<TileReport> = ids
        .iter()
        .map(|_| rx.recv_timeout(Duration::from_secs(20)).expect("a report"))
        .collect();
    reports.sort_by_key(|r| ids.iter().position(|id| *id == r.id));
    reports.into_iter().map(|r| r.file).collect()
}

fn age(file: &Path, by: Duration) {
    std::fs::File::options()
        .write(true)
        .open(file)
        .and_then(|f| f.set_modified(SystemTime::now() - by))
        .expect("set the time");
}

#[test]
fn pictures_are_fetched_once_and_kept() {
    let dir = temp_dir("tiles");
    let base = start(vec![
        route("/16/1/2.png", &picture(b"a")),
        route("/16/3/2.png", &picture(b"b")),
    ]);
    let files = load(&tiles(&dir, &base), &[A, B]);
    let file = files[0].clone().expect("loaded");
    assert_eq!(std::fs::read(&file).expect("read"), picture(b"a"));
    assert!(files[1].is_ok());
    // From the folder: this server is not there.
    let away = tiles(&dir, "http://127.0.0.1:1");
    assert_eq!(load(&away, &[A]), vec![Ok(file)]);
}

#[test]
fn an_old_picture_is_asked_for_again_and_used_if_there_is_no_new_one() {
    let dir = temp_dir("tiles");
    let file = dir.join("16-1-2.png");
    std::fs::write(&file, picture(b"old")).expect("write");
    age(&file, KEEP + Duration::from_secs(60));
    assert_eq!(
        load(&tiles(&dir, "http://127.0.0.1:1"), &[A]),
        vec![Ok(file.clone())]
    );
    assert_eq!(std::fs::read(&file).expect("read"), picture(b"old"));
    let base = start(vec![route("/16/1/2.png", &picture(b"new"))]);
    assert!(load(&tiles(&dir, &base), &[A])[0].is_ok());
    assert_eq!(std::fs::read(&file).expect("read"), picture(b"new"));
}

#[test]
fn what_is_no_picture_and_what_is_missing_are_refused() {
    let dir = temp_dir("tiles");
    let base = start(vec![route("/16/1/2.png", b"<html>blocked</html>")]);
    let files = load(&tiles(&dir, &base), &[A, B]);
    assert_eq!(files[0], Err("not a picture".to_owned()));
    assert!(files[1].is_err());
    assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
}

#[test]
fn only_the_oldest_pictures_go() {
    let dir = temp_dir("tiles");
    for (name, days) in [("a.png", 1), ("b.png", 3), ("c.png", 2), ("notes.txt", 9)] {
        let file = dir.join(name);
        std::fs::write(&file, PNG).expect("write");
        age(&file, Duration::from_secs(days * 24 * 3600));
    }
    let left = || {
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .map(|e| e.expect("entry").file_name().into_string().expect("name"))
            .collect();
        names.sort();
        names
    };
    remove_oldest(&dir, 3);
    assert_eq!(left().len(), 4);
    remove_oldest(&dir, 2);
    assert_eq!(left(), ["a.png", "c.png", "notes.txt"]);
}

#[test]
fn nothing_to_load_reports_nothing() {
    let (tx, rx) = mpsc::channel::<TileReport>();
    tiles(&temp_dir("tiles"), "http://127.0.0.1:1").load(Vec::new(), move |report| {
        let _ = tx.send(report);
    });
    assert!(rx.recv().is_err());
}
