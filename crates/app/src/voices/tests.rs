//! The voice downloads against a local fake server on 127.0.0.1 (plain HTTP is allowed only
//! there, and only with the test override).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

use super::*;

const MODEL_BYTES: &[u8] = b"a small model, not a real one";
const CONFIG_BYTES: &[u8] = b"{\"audio\":{}}";

/// A route: path, body, and how many body bytes are sent before the connection closes.
#[derive(Clone)]
struct Route {
    path: &'static str,
    body: Vec<u8>,
    cut: Option<usize>,
    delay: Duration,
}

fn route(path: &'static str, body: &[u8]) -> Route {
    Route {
        path,
        body: body.to_vec(),
        cut: None,
        delay: Duration::ZERO,
    }
}

fn start(routes: Vec<Route>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let routes = routes.clone();
            std::thread::spawn(move || serve(stream, &routes));
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn serve(stream: TcpStream, routes: &[Route]) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
    }
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let mut stream = stream;
    let Some(route) = routes.iter().find(|r| r.path == path) else {
        let _ =
            stream.write_all(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        route.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let body = route.cut.map_or(&route.body[..], |n| &route.body[..n]);
    // Half, a pause, the rest: a cancel can come in between.
    let (a, b) = body.split_at(body.len() / 2);
    let _ = stream.write_all(a);
    let _ = stream.flush();
    std::thread::sleep(route.delay);
    let _ = stream.write_all(b);
    let _ = stream.flush();
}

fn hex(bytes: &[u8]) -> &'static str {
    Box::leak(sums::hex(&sums::of(bytes)).into_boxed_str())
}

fn files() -> Files {
    Files {
        model: Pinned {
            path: "m.onnx",
            size: MODEL_BYTES.len() as u64,
            sha256: hex(MODEL_BYTES),
        },
        config: Pinned {
            path: "m.onnx.json",
            size: CONFIG_BYTES.len() as u64,
            sha256: hex(CONFIG_BYTES),
        },
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-voices-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

fn client(base: &str) -> Client {
    Client::new(
        Policy::from_env(Some(base)).for_voices(),
        "FennecPace/test".to_owned(),
    )
}

fn run(base: &str, root: &Path, cancel: &AtomicBool) -> (Result<(), VoiceFailure>, Vec<u64>) {
    let mut seen = Vec::new();
    let result = fetch(
        &client(base),
        &format!("{base}/"),
        VoiceChoice::Joe,
        &files(),
        root,
        cancel,
        &mut |done| seen.push(done),
    );
    (result, seen)
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn the_catalog_lists_every_voice_that_can_be_downloaded_somewhere() {
    // Without a bundled voice (Android) every voice but the system's is downloaded.
    for voice in VoiceChoice::ALL {
        assert_eq!(
            catalog(voice).is_some(),
            voice.downloadable(None),
            "{voice:?}"
        );
    }
    let joe = catalog(VoiceChoice::Joe).expect("joe");
    assert_eq!(download_bytes(VoiceChoice::Joe), joe.size());
    assert_eq!(crate::model::voices::megabytes(joe.size()), "63 MB");
    let kathleen = catalog(VoiceChoice::Kathleen).expect("kathleen");
    assert_eq!(crate::model::voices::megabytes(kathleen.size()), "63 MB");
    assert_eq!(download_bytes(VoiceChoice::System), 0);
    for voice in VoiceChoice::ALL {
        let Some(files) = catalog(voice) else {
            continue;
        };
        for (pinned, ending) in [(files.model, ".onnx"), (files.config, ".onnx.json")] {
            let url = format!("{BASE}{}", pinned.path);
            assert!(url.starts_with("https://huggingface.co/"), "{url}");
            assert!(Policy::voices().check(&url).is_ok(), "{url}");
            assert!(pinned.path.ends_with(ending), "{url}");
            assert!(pinned.size > 0, "{url}");
            assert_eq!(pinned.sha256.len(), 64, "{url}");
            assert!(
                pinned
                    .sha256
                    .chars()
                    .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
                "{url}"
            );
        }
        // The model and its settings belong together.
        assert_eq!(
            format!("{}.json", files.model.path),
            files.config.path,
            "{voice:?}"
        );
        assert!(files.model.size > 1_000_000, "{voice:?}");
    }
}

#[test]
fn a_good_download_is_put_in_place_and_found_again() {
    let base = start(vec![
        route("/m.onnx", MODEL_BYTES),
        route("/m.onnx.json", CONFIG_BYTES),
    ]);
    let root = temp_dir("ok");
    let (result, seen) = run(&base, &root, &AtomicBool::new(false));
    assert_eq!(result, Ok(()));
    assert_eq!(seen.last().copied(), Some(files().size()));
    let dir = folder(&root, VoiceChoice::Joe);
    assert_eq!(names(&dir), [MODEL, CONFIG]);
    assert_eq!(std::fs::read(dir.join(MODEL)).expect("model"), MODEL_BYTES);
    assert!(ready(&root, VoiceChoice::Joe, &files()));
    assert!(remove(&root, VoiceChoice::Joe));
    assert!(!dir.exists());
    assert!(!ready(&root, VoiceChoice::Joe, &files()));
    let _ = std::fs::remove_dir_all(&root);
}

/// Android: Kathleen is downloaded into its own folder like the others, found by the scan,
/// and Remove takes every file of it and the folder.
#[test]
fn kathleen_downloads_into_her_folder_and_is_removed_again() {
    let base = start(vec![
        route("/m.onnx", MODEL_BYTES),
        route("/m.onnx.json", CONFIG_BYTES),
    ]);
    let root = temp_dir("kathleen");
    let voices = Voices::with_source(root.clone(), client(&base), format!("{base}/"), |voice| {
        (voice == VoiceChoice::Kathleen).then(files)
    });
    let (tx, rx) = mpsc::channel();
    voices.download(VoiceChoice::Kathleen, move |r| {
        let _ = tx.send(r);
    });
    let last = loop {
        if let VoiceReport::Downloaded(voice, result) =
            rx.recv_timeout(Duration::from_secs(10)).expect("report")
        {
            break (voice, result);
        }
    };
    assert_eq!(last, (VoiceChoice::Kathleen, Ok(())));
    let dir = root.join("kathleen");
    assert_eq!(names(&dir), [MODEL, CONFIG]);
    assert_eq!(voices.scan(), [VoiceChoice::Kathleen]);
    let (tx, rx) = mpsc::channel();
    voices.remove(VoiceChoice::Kathleen, move |r| {
        let _ = tx.send(r);
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)).expect("report"),
        VoiceReport::Removed(VoiceChoice::Kathleen, true)
    );
    assert!(!dir.exists());
    assert!(voices.scan().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_damaged_download_leaves_nothing() {
    let mut wrong = MODEL_BYTES.to_vec();
    wrong[3] ^= 1;
    let mut cut = route("/m.onnx", MODEL_BYTES);
    cut.cut = Some(5);
    let longer = [MODEL_BYTES, b"more"].concat();
    for model in [route("/m.onnx", &wrong), cut, route("/m.onnx", &longer)] {
        let base = start(vec![model, route("/m.onnx.json", CONFIG_BYTES)]);
        let root = temp_dir("damaged");
        let (result, _) = run(&base, &root, &AtomicBool::new(false));
        assert_eq!(result, Err(VoiceFailure::Damaged));
        assert!(names(&folder(&root, VoiceChoice::Joe)).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn a_cancelled_download_leaves_nothing() {
    let mut slow = route("/m.onnx", MODEL_BYTES);
    slow.delay = Duration::from_secs(2);
    let base = start(vec![slow, route("/m.onnx.json", CONFIG_BYTES)]);
    let root = temp_dir("cancel");
    let voices = Voices::with_source(root.clone(), client(&base), format!("{base}/"), |voice| {
        (voice == VoiceChoice::Joe).then(files)
    });
    let (tx, rx) = mpsc::channel();
    voices.download(VoiceChoice::Joe, move |r| {
        let _ = tx.send(r);
    });
    // The settings are in; the model is half there.
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).expect("report") {
            VoiceReport::Progress(_, done, _) if done > CONFIG_BYTES.len() as u64 => break,
            other @ VoiceReport::Downloaded(..) => panic!("finished before the cancel: {other:?}"),
            _ => {}
        }
    }
    voices.cancel(VoiceChoice::Joe);
    let last = loop {
        if let VoiceReport::Downloaded(voice, result) =
            rx.recv_timeout(Duration::from_secs(10)).expect("report")
        {
            break (voice, result);
        }
    };
    assert_eq!(last, (VoiceChoice::Joe, Err(VoiceFailure::Cancelled)));
    assert!(names(&folder(&root, VoiceChoice::Joe)).is_empty());
    assert!(voices.scan().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn offline_the_download_fails_and_leaves_nothing() {
    // A port nobody listens on.
    let port = TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let root = temp_dir("offline");
    let (result, _) = run(&base, &root, &AtomicBool::new(false));
    assert_eq!(result, Err(VoiceFailure::Failed));
    assert!(names(&folder(&root, VoiceChoice::Joe)).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// Downloads `voice` through `voices` and waits for its end.
fn download_and_wait(voices: &Voices, voice: VoiceChoice) -> Result<(), VoiceFailure> {
    let (tx, rx) = mpsc::channel();
    voices.download(voice, move |r| {
        let _ = tx.send(r);
    });
    loop {
        if let VoiceReport::Downloaded(done, result) =
            rx.recv_timeout(Duration::from_secs(10)).expect("report")
        {
            assert_eq!(done, voice);
            return result;
        }
    }
}

/// One of the newer voices goes the same way as Joe: into its own folder, found by the scan,
/// removed with its folder. Two voices downloaded at once both arrive, and removing one
/// leaves the other as it was.
#[test]
fn two_voices_download_at_once_and_removing_one_keeps_the_other() {
    let mut slow = route("/m.onnx", MODEL_BYTES);
    slow.delay = Duration::from_millis(300);
    let base = start(vec![slow, route("/m.onnx.json", CONFIG_BYTES)]);
    let root = temp_dir("two");
    let voices = Voices::with_source(root.clone(), client(&base), format!("{base}/"), |voice| {
        (voice == VoiceChoice::Cori || voice == VoiceChoice::Norman).then(files)
    });
    let (tx, rx) = mpsc::channel();
    for voice in [VoiceChoice::Cori, VoiceChoice::Norman] {
        let tx = tx.clone();
        voices.download(voice, move |r| {
            let _ = tx.send(r);
        });
    }
    let mut ended = Vec::new();
    while ended.len() < 2 {
        if let VoiceReport::Downloaded(voice, result) =
            rx.recv_timeout(Duration::from_secs(10)).expect("report")
        {
            assert_eq!(result, Ok(()), "{voice:?}");
            ended.push(voice);
        }
    }
    ended.sort_by_key(|v| v.index());
    assert_eq!(ended, [VoiceChoice::Cori, VoiceChoice::Norman]);
    assert_eq!(names(&root.join("cori")), [MODEL, CONFIG]);
    assert_eq!(names(&root.join("norman")), [MODEL, CONFIG]);
    assert_eq!(voices.scan(), [VoiceChoice::Cori, VoiceChoice::Norman]);

    let (tx, rx) = mpsc::channel();
    voices.remove(VoiceChoice::Cori, move |r| {
        let _ = tx.send(r);
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)).expect("report"),
        VoiceReport::Removed(VoiceChoice::Cori, true)
    );
    assert!(!root.join("cori").exists());
    assert_eq!(names(&root.join("norman")), [MODEL, CONFIG]);
    assert_eq!(
        std::fs::read(root.join("norman").join(MODEL)).expect("model"),
        MODEL_BYTES
    );
    assert_eq!(voices.scan(), [VoiceChoice::Norman]);
    // Downloaded again after its removal.
    assert_eq!(download_and_wait(&voices, VoiceChoice::Cori), Ok(()));
    assert_eq!(voices.scan(), [VoiceChoice::Cori, VoiceChoice::Norman]);
    let _ = std::fs::remove_dir_all(&root);
}

/// A cancel of one voice stops only that one.
#[test]
fn cancelling_one_download_leaves_the_other_running() {
    let mut slow = route("/m.onnx", MODEL_BYTES);
    slow.delay = Duration::from_secs(2);
    let base = start(vec![slow, route("/m.onnx.json", CONFIG_BYTES)]);
    let root = temp_dir("cancel-one");
    let voices = Voices::with_source(root.clone(), client(&base), format!("{base}/"), |voice| {
        (voice == VoiceChoice::Mike || voice == VoiceChoice::Kristin).then(files)
    });
    let (tx, rx) = mpsc::channel();
    for voice in [VoiceChoice::Mike, VoiceChoice::Kristin] {
        let tx = tx.clone();
        voices.download(voice, move |r| {
            let _ = tx.send(r);
        });
    }
    // Mike's settings are in and his model is half there.
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).expect("report") {
            VoiceReport::Progress(VoiceChoice::Mike, done, _)
                if done > CONFIG_BYTES.len() as u64 =>
            {
                break;
            }
            other @ VoiceReport::Downloaded(..) => panic!("finished before the cancel: {other:?}"),
            _ => {}
        }
    }
    voices.cancel(VoiceChoice::Mike);
    let mut ended = Vec::new();
    while ended.len() < 2 {
        if let VoiceReport::Downloaded(voice, result) =
            rx.recv_timeout(Duration::from_secs(10)).expect("report")
        {
            ended.push((voice, result));
        }
    }
    ended.sort_by_key(|(v, _)| v.index());
    assert_eq!(
        ended,
        [
            (VoiceChoice::Kristin, Ok(())),
            (VoiceChoice::Mike, Err(VoiceFailure::Cancelled))
        ]
    );
    assert!(names(&root.join("mike")).is_empty());
    assert_eq!(voices.scan(), [VoiceChoice::Kristin]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_scan_removes_leftovers_and_finds_the_downloaded_voices() {
    let root = temp_dir("scan");
    let voices = Voices::new(root.clone());
    let joe = folder(&root, VoiceChoice::Joe);
    std::fs::create_dir_all(&joe).expect("dir");
    std::fs::write(joe.join("voice.onnx.part"), b"half").expect("part");
    assert!(voices.scan().is_empty());
    assert!(names(&joe).is_empty());
    // Files of the pinned sizes count as there.
    let files = catalog(VoiceChoice::Joe).expect("joe");
    let model = std::fs::File::create(joe.join(MODEL)).expect("model");
    model.set_len(files.model.size).expect("size");
    let config = std::fs::File::create(joe.join(CONFIG)).expect("config");
    config.set_len(files.config.size).expect("size");
    assert_eq!(voices.scan(), [VoiceChoice::Joe]);
    // A model of another size does not.
    model.set_len(5).expect("size");
    assert!(voices.scan().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// Downloads every pinned voice of the table from the real host into a temporary folder and
/// checks it, as the app does (about 570 MB).
#[test]
#[ignore = "downloads about 570 MB from the voice host; run with --ignored"]
fn the_pinned_voices_download_and_check_out() {
    let root = temp_dir("real");
    let voices = Voices::new(root.clone());
    let mut pinned = Vec::new();
    for voice in VoiceChoice::ALL {
        let Some(files) = catalog(voice) else {
            continue;
        };
        let result = fetch(
            &voices.client,
            BASE,
            voice,
            &files,
            &root,
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert_eq!(result, Ok(()), "{voice:?}");
        assert!(ready(&root, voice, &files));
        pinned.push(voice);
    }
    assert_eq!(pinned.len(), VoiceChoice::COUNT - 1);
    assert_eq!(voices.scan(), pinned);
    let _ = std::fs::remove_dir_all(&root);
}
