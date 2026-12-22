#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::ffi::OsString;
use std::path::PathBuf;

use super::*;

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

/// A frame with any length field and body.
fn raw_frame(length: u16, body: &[u8]) -> Vec<u8> {
    let mut frame = TAG.to_vec();
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(body);
    frame
}

/// An absolute path of exactly `len` bytes.
fn path_of_len(len: usize) -> PathBuf {
    let mut text = String::from("/");
    text.push_str(&"a".repeat(len - 1));
    PathBuf::from(text)
}

// --- waiting for the receiver ----------------------------------------------------------------

#[test]
fn a_receiver_that_never_answers_is_not_waited_for() {
    let (release, hangs) = std::sync::mpsc::channel::<()>();
    let started = std::time::Instant::now();
    let taken = answered_within(Duration::from_millis(50), move || hangs.recv().is_err());
    assert!(!taken);
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(release);
    assert!(answered_within(Duration::from_secs(5), || true));
    assert!(!answered_within(Duration::from_secs(5), || false));
}

// --- arguments -------------------------------------------------------------------------------

#[test]
fn no_argument_opens_no_file() {
    assert_eq!(file_argument(args(&[])), None);
}

#[test]
fn a_path_is_the_file() {
    assert_eq!(
        file_argument(args(&["/home/u/plan.fpworkouts"])),
        Some(PathBuf::from("/home/u/plan.fpworkouts"))
    );
}

#[test]
fn of_several_the_first_path_wins_and_options_are_skipped() {
    assert_eq!(
        file_argument(args(&[
            "--verbose",
            "-x",
            "first.fpworkouts",
            "second.fpworkouts"
        ])),
        Some(PathBuf::from("first.fpworkouts"))
    );
}

#[test]
fn an_empty_argument_is_skipped() {
    assert_eq!(file_argument(args(&[""])), None);
    assert_eq!(
        file_argument(args(&["", "a.fpworkouts"])),
        Some(PathBuf::from("a.fpworkouts"))
    );
}

#[test]
fn only_options_open_no_file() {
    assert_eq!(file_argument(args(&["--help", "-"])), None);
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_is_kept_as_it_is() {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let raw = b"/tmp/plan-\xff\xfe.fpworkouts".to_vec();
    let file = file_argument(vec![OsString::from_vec(raw.clone())]).expect("a path");
    assert_eq!(file.as_os_str().as_bytes(), raw.as_slice());
    // And it crosses the handoff unchanged.
    assert_eq!(decode(&encode(&file).expect("frame")), Ok(file));
}

#[test]
fn a_relative_path_is_made_absolute_against_the_current_folder() {
    let made = absolute(std::path::Path::new("plan.fpworkouts"));
    assert!(made.is_absolute());
    assert_eq!(
        made,
        std::env::current_dir()
            .expect("cwd")
            .join("plan.fpworkouts")
    );
}

#[test]
fn the_users_file_is_never_a_copy() {
    let Picked::File(file) = picked(PathBuf::from("/home/u/plan.fpworkouts")) else {
        panic!("a file");
    };
    assert!(!file.copy, "a non-copy is never removed");
    assert_eq!(file.name, "/home/u/plan.fpworkouts");
    // Neither way of letting a file go removes it.
    let dir = std::env::temp_dir().join(format!("fennecpace-handoff-keep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("keep.fpworkouts");
    std::fs::write(&path, b"{}").expect("write");
    crate::open_with::discard(picked(path.clone()));
    assert!(path.exists());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(rx);
    crate::open_with::WorkoutFileOpener { messages: tx }.open(picked(path.clone()));
    assert!(path.exists(), "a gone controller does not remove it either");
}

// --- framing ---------------------------------------------------------------------------------

#[test]
fn a_frame_round_trips() {
    let path = PathBuf::from("/home/u/plan.fpworkouts");
    assert_eq!(decode(&encode(&path).expect("frame")), Ok(path));
}

#[test]
fn an_empty_message_or_length_is_refused() {
    assert_eq!(decode(b""), Err(FrameError::Empty));
    assert_eq!(decode(&raw_frame(0, b"")), Err(FrameError::Empty));
    assert_eq!(encode(std::path::Path::new("")), None);
}

#[test]
fn a_path_of_exactly_the_limit_crosses() {
    let path = path_of_len(MAX_PATH_BYTES);
    let frame = encode(&path).expect("frame");
    assert_eq!(frame.len(), MAX_FRAME);
    assert_eq!(decode(&frame), Ok(path));
}

#[test]
fn a_path_one_byte_over_the_limit_is_refused_both_ways() {
    let path = path_of_len(MAX_PATH_BYTES + 1);
    assert_eq!(encode(&path), None);
    let length = u16::try_from(MAX_PATH_BYTES + 1).expect("fits");
    let body = path.to_str().expect("text").as_bytes();
    assert_eq!(decode(&raw_frame(length, body)), Err(FrameError::TooLong));
}

#[test]
fn a_truncated_frame_is_refused() {
    let frame = encode(std::path::Path::new("/home/u/plan.fpworkouts")).expect("frame");
    for cut in [1, TAG.len(), HEADER - 1, HEADER, frame.len() - 1] {
        assert_eq!(
            decode(&frame[..cut]),
            Err(FrameError::Truncated),
            "cut {cut}"
        );
    }
}

#[test]
fn garbage_is_refused() {
    assert_eq!(decode(b"GET / HTTP/1.1\r\n\r\n"), Err(FrameError::Garbage));
    assert_eq!(
        decode(b"F"),
        Err(FrameError::Truncated),
        "a prefix of the tag"
    );
    assert_eq!(decode(b"X"), Err(FrameError::Garbage));
    let mut trailing = encode(std::path::Path::new("/a.fpworkouts")).expect("frame");
    trailing.push(b'x');
    assert_eq!(
        decode(&trailing),
        Err(FrameError::Garbage),
        "bytes after the path"
    );
}

#[test]
fn a_frame_that_is_no_absolute_path_is_refused() {
    assert_eq!(
        decode(&raw_frame(13, b"a.fpworkouts\0")),
        Err(FrameError::NotAPath)
    );
    assert_eq!(
        decode(&raw_frame(12, b"a.fpworkouts")),
        Err(FrameError::NotAPath),
        "relative"
    );
    assert_eq!(encode(std::path::Path::new("a.fpworkouts")), None);
}

// --- the handoff on Linux ----------------------------------------------------------------------

#[cfg(unix)]
mod linux {
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::super::*;

    fn place(tag: &str) -> Place {
        let dir =
            std::env::temp_dir().join(format!("fennecpace-handoff-{tag}-{}", std::process::id()));
        // Left over from an earlier run with the same process id: start clean.
        let _ = std::fs::remove_dir_all(&dir);
        Place::at(dir)
    }

    fn receiver(place: &Place) -> (Listening, mpsc::Receiver<PathBuf>) {
        let (tx, rx) = mpsc::channel();
        let listening = listen(
            place,
            Box::new(move |path| {
                let _ = tx.send(path);
            }),
        )
        .expect("listen")
        .expect("the receiver");
        (listening, rx)
    }

    /// Sends raw bytes as a sender would and returns the answer, if any.
    fn send_raw(place: &Place, bytes: &[u8]) -> Option<u8> {
        let mut stream = UnixStream::connect(place.socket()).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        stream.write_all(bytes).expect("write");
        stream.shutdown(Shutdown::Write).expect("shutdown");
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        answer.first().copied()
    }

    #[test]
    fn a_path_reaches_the_running_instance() {
        let place = place("end-to-end");
        let (_listening, rx) = receiver(&place);
        let path = PathBuf::from("/home/u/plan.fpworkouts");
        assert!(hand_over(&place, &path));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(path));
    }

    #[test]
    fn the_socket_is_for_the_user_only() {
        let place = place("mode");
        let (_listening, _rx) = receiver(&place);
        let mode = std::fs::metadata(place.socket())
            .expect("socket")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn without_a_running_instance_nothing_is_handed_over() {
        let place = place("none");
        assert!(!hand_over(&place, std::path::Path::new("/a.fpworkouts")));
    }

    #[test]
    fn a_stale_socket_does_not_block_a_start() {
        let place = place("stale");
        std::fs::create_dir_all(place.socket().parent().expect("dir")).expect("dir");
        // A socket nobody listens on any more: its instance is gone.
        drop(UnixListener::bind(place.socket()).expect("bind"));
        assert!(place.socket().exists());
        // A start with a file finds nobody and opens a window of its own, at once.
        let started = std::time::Instant::now();
        assert!(!hand_over(&place, std::path::Path::new("/a.fpworkouts")));
        assert!(
            started.elapsed() < STARTING_WAIT,
            "no wait for a dead instance"
        );
        // And it becomes the receiver in place of the dead one.
        let (_listening, rx) = receiver(&place);
        assert!(hand_over(&place, std::path::Path::new("/b.fpworkouts")));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(PathBuf::from("/b.fpworkouts"))
        );
    }

    #[test]
    fn a_second_instance_does_not_take_over_the_receiver() {
        let place = place("second");
        let (_first, rx) = receiver(&place);
        let second =
            listen(&place, Box::new(|_| panic!("the second never receives"))).expect("listen");
        assert!(second.is_none());
        assert!(hand_over(&place, std::path::Path::new("/a.fpworkouts")));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(PathBuf::from("/a.fpworkouts"))
        );
    }

    #[test]
    fn a_closed_receiver_removes_its_socket_and_the_next_start_receives() {
        let place = place("closed");
        let (first, _rx) = receiver(&place);
        drop(first);
        assert!(!place.socket().exists());
        assert!(!hand_over(&place, std::path::Path::new("/a.fpworkouts")));
        let (_next, rx) = receiver(&place);
        assert!(hand_over(&place, std::path::Path::new("/a.fpworkouts")));
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn a_file_where_the_socket_goes_is_left_alone() {
        let place = place("not-a-socket");
        std::fs::create_dir_all(place.socket().parent().expect("dir")).expect("dir");
        std::fs::write(place.socket(), b"mine").expect("write");
        assert!(listen(&place, Box::new(|_| {})).is_err());
        assert_eq!(std::fs::read(place.socket()).expect("kept"), b"mine");
    }

    #[test]
    fn bad_messages_get_no_answer_and_deliver_nothing() {
        let place = place("bad");
        let (_listening, rx) = receiver(&place);
        let good = encode(std::path::Path::new("/a.fpworkouts")).expect("frame");
        let mut over = good.clone();
        over.push(b'x');
        let long = vec![b'x'; MAX_FRAME + 10];
        for bad in [&b""[..], &good[..good.len() - 1], &over, b"garbage", &long] {
            assert_eq!(send_raw(&place, bad), None, "{bad:?}");
        }
        assert!(rx.try_recv().is_err(), "nothing delivered");
        // The receiver still works afterwards.
        assert_eq!(send_raw(&place, &good), Some(ACCEPTED));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(PathBuf::from("/a.fpworkouts"))
        );
    }

    #[test]
    fn a_path_of_the_limit_crosses_the_socket() {
        let place = place("limit");
        let (_listening, rx) = receiver(&place);
        let mut text = String::from("/");
        text.push_str(&"a".repeat(MAX_PATH_BYTES - 1));
        let path = PathBuf::from(text);
        assert!(hand_over(&place, &path));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(path));
    }
}
