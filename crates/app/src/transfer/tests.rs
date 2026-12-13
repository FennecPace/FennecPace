//! The transfer end to end over loopback: real sockets on 127.0.0.1, a port the system picks.
//! One test per boundary; a relay between the two sides stands in for someone on the network
//! who changes, cuts or records the traffic.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use super::link::{Link, Secret};
use super::receive::{self, FetchError, fetch};
use super::send::{self, Ended, Offer, Progress};
use super::wire::{CHUNK, GREETING_LEN, MAGIC, TAG_LEN};

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// Generous where a test does not look at time, so a busy machine does not fail it.
const SENDER: send::Limits = send::Limits {
    lifetime: Duration::from_secs(60),
    handshake: Duration::from_secs(10),
    io: Duration::from_secs(10),
    max_failures: 3,
};

const RECEIVER: receive::Limits = receive::Limits {
    connect: Duration::from_secs(5),
    io: Duration::from_secs(10),
    total: Duration::from_secs(30),
    max_bytes: 4 * 1024 * 1024,
};

static NEVER: AtomicBool = AtomicBool::new(false);

/// How long a test waits for a report that must come.
const PATIENCE: Duration = Duration::from_secs(20);

/// Bytes that differ from frame to frame.
fn file(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from((i * 7 + i / 251) % 256).expect("below 256"))
        .collect()
}

fn offer(data: &[u8], limits: send::Limits) -> (Offer, Receiver<Progress>) {
    let (tx, rx) = mpsc::channel();
    let offer = Offer::start(LOOPBACK, data.to_vec(), limits, move |p| {
        let _ = tx.send(p);
    })
    .expect("an offer on loopback");
    (offer, rx)
}

fn next(progress: &Receiver<Progress>) -> Progress {
    progress.recv_timeout(PATIENCE).expect("a report")
}

/// The same link with another secret.
fn wrong(link: &Link) -> Link {
    Link::new(link.addr(), Secret::from_bytes([0x11; 32])).expect("local")
}

/// The same link through `addr`.
fn through(link: &Link, addr: SocketAddr) -> Link {
    Link::new(addr, link.secret().clone()).expect("local")
}

/// Stands between the two sides: takes one connection, passes the receiver's bytes on as
/// they are and the sender's through `change`, which gets each byte with its place in the
/// stream and gives the byte to pass on, or `None` to cut the connection there. What was
/// passed to the receiver comes back on the channel.
fn relay(
    sender: SocketAddr,
    mut change: impl FnMut(usize, u8) -> Option<u8> + Send + 'static,
) -> (SocketAddr, Receiver<Vec<u8>>) {
    let listener = TcpListener::bind((LOOPBACK, 0)).expect("relay");
    let addr = listener.local_addr().expect("relay address");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (down, _) = listener.accept().expect("the receiver");
        let up = TcpStream::connect(sender).expect("the sender");
        let (mut down_read, mut up_write) = (
            down.try_clone().expect("clone"),
            up.try_clone().expect("clone"),
        );
        std::thread::spawn(move || {
            let mut buf = [0_u8; 4096];
            while let Ok(n) = down_read.read(&mut buf) {
                if n == 0 || up_write.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        });
        let (mut up, mut down) = (up, down);
        let mut passed = Vec::new();
        let mut buf = [0_u8; 4096];
        'stream: while let Ok(n) = up.read(&mut buf) {
            if n == 0 {
                break;
            }
            for &byte in &buf[..n] {
                let Some(byte) = change(passed.len(), byte) else {
                    break 'stream;
                };
                passed.push(byte);
                if down.write_all(&[byte]).is_err() {
                    break 'stream;
                }
            }
        }
        let _ = down.shutdown(Shutdown::Both);
        let _ = up.shutdown(Shutdown::Both);
        let _ = tx.send(passed);
    });
    (addr, rx)
}

/// A listener that takes one connection, says `words` and then keeps it open, silent.
fn impostor(words: Vec<u8>) -> SocketAddr {
    let listener = TcpListener::bind((LOOPBACK, 0)).expect("impostor");
    let addr = listener.local_addr().expect("impostor address");
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a client");
        let _ = stream.write_all(&words);
        std::thread::sleep(PATIENCE);
    });
    addr
}

#[test]
fn the_file_arrives_whole_and_the_secret_is_spent() {
    // Several frames, the last one short.
    let data = file(3 * CHUNK + 17);
    let (offer, progress) = offer(&data, SENDER);
    assert_eq!(next(&progress), Progress::Waiting);

    let fetched = fetch(offer.link(), &RECEIVER, &NEVER).expect("fetched");

    assert_eq!(fetched, data);
    assert_eq!(next(&progress), Progress::Sending);
    assert_eq!(next(&progress), Progress::Done);
    // A second fetch with the same link, after the success: nothing listens any more.
    assert_eq!(
        fetch(offer.link(), &RECEIVER, &NEVER),
        Err(FetchError::Unreachable)
    );
}

#[test]
fn files_at_the_frame_boundaries_arrive_whole() {
    for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1] {
        let data = file(len);
        let (offer, progress) = offer(&data, SENDER);
        assert_eq!(
            fetch(offer.link(), &RECEIVER, &NEVER).as_deref(),
            Ok(data.as_slice()),
            "{len} bytes"
        );
        assert_eq!(next(&progress), Progress::Waiting);
        assert_eq!(next(&progress), Progress::Sending);
        assert_eq!(next(&progress), Progress::Done, "{len} bytes");
    }
}

#[test]
fn a_wrong_secret_gets_nothing_and_the_right_one_still_works() {
    let data = file(1000);
    let (offer, progress) = offer(&data, SENDER);

    assert_eq!(
        fetch(&wrong(offer.link()), &RECEIVER, &NEVER),
        Err(FetchError::Refused)
    );
    // The sender never started sending: waiting, then waiting again after the failure.
    assert_eq!(next(&progress), Progress::Waiting);
    assert_eq!(next(&progress), Progress::Waiting);

    assert_eq!(fetch(offer.link(), &RECEIVER, &NEVER), Ok(data));
    assert_eq!(next(&progress), Progress::Sending);
    assert_eq!(next(&progress), Progress::Done);
}

#[test]
fn too_many_failed_attempts_end_the_offer() {
    let limits = send::Limits {
        max_failures: 2,
        ..SENDER
    };
    let (offer, progress) = offer(&file(1000), limits);
    let bad = wrong(offer.link());

    assert_eq!(fetch(&bad, &RECEIVER, &NEVER), Err(FetchError::Refused));
    assert_eq!(fetch(&bad, &RECEIVER, &NEVER), Err(FetchError::Refused));

    assert_eq!(next(&progress), Progress::Waiting);
    assert_eq!(next(&progress), Progress::Waiting);
    assert_eq!(next(&progress), Progress::Ended(Ended::TooManyAttempts));
    // The right secret comes too late.
    assert_eq!(
        fetch(offer.link(), &RECEIVER, &NEVER),
        Err(FetchError::Unreachable)
    );
}

#[test]
fn a_client_that_says_nothing_is_a_failed_attempt() {
    let limits = send::Limits {
        handshake: Duration::from_millis(200),
        max_failures: 1,
        ..SENDER
    };
    let (offer, progress) = offer(&file(1000), limits);
    assert_eq!(next(&progress), Progress::Waiting);

    let silent = TcpStream::connect(offer.link().addr()).expect("connected");

    assert_eq!(next(&progress), Progress::Ended(Ended::TooManyAttempts));
    drop(silent);
}

#[test]
fn a_client_that_says_something_else_gets_nothing() {
    let limits = send::Limits {
        max_failures: 1,
        ..SENDER
    };
    let (offer, progress) = offer(&file(1000), limits);
    let mut stream = TcpStream::connect(offer.link().addr()).expect("connected");
    stream
        .set_read_timeout(Some(PATIENCE))
        .expect("read timeout");

    stream
        .write_all(&[b'G'; super::wire::ANSWER_LEN])
        .expect("written");
    let mut got = Vec::new();
    let _ = stream.read_to_end(&mut got);

    // The greeting and not a byte more.
    assert_eq!(got.len(), GREETING_LEN);
    assert_eq!(&got[..MAGIC.len()], MAGIC);
    assert_eq!(next(&progress), Progress::Waiting);
    assert_eq!(next(&progress), Progress::Ended(Ended::TooManyAttempts));
}

#[test]
fn data_changed_on_the_way_is_refused() {
    let data = file(CHUNK + 500);
    let (offer, progress) = offer(&data, SENDER);
    // One bit in the middle of the second data frame.
    let at = GREETING_LEN + (5 + 8 + TAG_LEN) + (5 + CHUNK + TAG_LEN) + 5 + 250;
    let (addr, _) = relay(offer.link().addr(), move |i, byte| {
        Some(if i == at { byte ^ 0x04 } else { byte })
    });

    assert_eq!(
        fetch(&through(offer.link(), addr), &RECEIVER, &NEVER),
        Err(FetchError::Tampered)
    );
    assert_eq!(next(&progress), Progress::Waiting);
    assert_eq!(next(&progress), Progress::Sending);
    // The sender wrote everything and heard no confirmation: it says so, and the secret is
    // spent.
    assert_eq!(next(&progress), Progress::Ended(Ended::Unconfirmed));
}

#[test]
fn data_cut_short_is_refused() {
    let data = file(CHUNK + 500);
    let whole = GREETING_LEN + (5 + 8 + TAG_LEN) + (5 + CHUNK + TAG_LEN) + (5 + 500 + TAG_LEN);
    // In the middle of the second data frame; and at the frame boundary behind the last data
    // frame, where every byte of the file arrived but the end frame is missing.
    for cut in [whole - 300, whole] {
        let (offer, _progress) = offer(&data, SENDER);
        let (addr, _) = relay(offer.link().addr(), move |i, byte| {
            (i < cut).then_some(byte)
        });
        assert_eq!(
            fetch(&through(offer.link(), addr), &RECEIVER, &NEVER),
            Err(FetchError::Truncated),
            "cut at {cut}"
        );
    }
}

#[test]
fn a_recorded_transfer_does_not_pass_as_a_new_one() {
    let data = file(2000);
    let (offer, _progress) = offer(&data, SENDER);
    let (addr, recorded) = relay(offer.link().addr(), |_, byte| Some(byte));
    assert_eq!(
        fetch(&through(offer.link(), addr), &RECEIVER, &NEVER),
        Ok(data)
    );
    let recorded = recorded.recv_timeout(PATIENCE).expect("the recording");

    // Someone without the secret plays the sender's side of that session to a new fetch.
    let replay = impostor(recorded);

    assert_eq!(
        fetch(&through(offer.link(), replay), &RECEIVER, &NEVER),
        Err(FetchError::Tampered)
    );
}

#[test]
fn a_file_bigger_than_the_limit_is_refused_before_its_data() {
    let (offer, progress) = offer(&file(1001), SENDER);
    let limits = receive::Limits {
        max_bytes: 1000,
        ..RECEIVER
    };

    assert_eq!(
        fetch(offer.link(), &limits, &NEVER),
        Err(FetchError::TooBig)
    );
    // Exactly at the limit it is taken (a new offer: the first is used up by the try).
    drop(progress);
    let (offer, _progress) = self::offer(&file(1000), SENDER);
    assert_eq!(fetch(offer.link(), &limits, &NEVER), Ok(file(1000)));
}

#[test]
fn a_public_address_is_never_connected() {
    let link = Link::unchecked(
        "93.184.216.34:47231".parse().expect("address"),
        Secret::from_bytes([1; 32]),
    );
    let limits = receive::Limits {
        connect: Duration::from_secs(30),
        ..RECEIVER
    };
    let started = std::time::Instant::now();

    assert_eq!(fetch(&link, &limits, &NEVER), Err(FetchError::NotLocal));
    // Refused by the rule, not by a connection that failed.
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_service_that_is_no_sender_is_told_nothing() {
    let listener = TcpListener::bind((LOOPBACK, 0)).expect("service");
    let addr = listener.local_addr().expect("address");
    let heard = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a client");
        stream
            .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
            .expect("written");
        let _ = stream.shutdown(Shutdown::Write);
        let mut heard = Vec::new();
        let _ = stream.read_to_end(&mut heard);
        heard
    });
    let link = Link::new(addr, Secret::from_bytes([1; 32])).expect("local");

    assert_eq!(fetch(&link, &RECEIVER, &NEVER), Err(FetchError::NotASender));
    assert_eq!(heard.join().expect("the service"), b"", "not a byte sent");
}

#[test]
fn a_sender_that_goes_silent_times_out() {
    let limits = receive::Limits {
        io: Duration::from_millis(200),
        ..RECEIVER
    };
    // Silent from the start, and silent after a proper greeting.
    let mut greeting = MAGIC.to_vec();
    greeting.extend_from_slice(&[7; 16]);
    for words in [Vec::new(), greeting] {
        let link = Link::new(impostor(words), Secret::from_bytes([1; 32])).expect("local");
        assert_eq!(fetch(&link, &limits, &NEVER), Err(FetchError::TimedOut));
    }
}

#[test]
fn a_fetch_that_takes_too_long_in_all_times_out() {
    let (offer, _progress) = offer(&file(1000), SENDER);
    let limits = receive::Limits {
        total: Duration::ZERO,
        ..RECEIVER
    };
    assert_eq!(
        fetch(offer.link(), &limits, &NEVER),
        Err(FetchError::TimedOut)
    );
}

#[test]
fn an_offer_nobody_takes_times_out_and_stops_listening() {
    let limits = send::Limits {
        lifetime: Duration::from_millis(150),
        ..SENDER
    };
    let (offer, progress) = offer(&file(1000), limits);

    assert_eq!(next(&progress), Progress::Waiting);
    assert_eq!(next(&progress), Progress::Ended(Ended::TimedOut));
    assert_eq!(
        fetch(offer.link(), &RECEIVER, &NEVER),
        Err(FetchError::Unreachable)
    );
}

#[test]
fn a_closed_offer_stops_listening() {
    let (offer, progress) = offer(&file(1000), SENDER);
    assert_eq!(next(&progress), Progress::Waiting);
    let link = offer.link().clone();

    drop(offer);

    // The thread ends without another report (the channel closes with it); from then on
    // nothing answers.
    assert!(progress.recv_timeout(PATIENCE).is_err());
    assert_eq!(
        fetch(&link, &RECEIVER, &NEVER),
        Err(FetchError::Unreachable)
    );
}

#[test]
fn a_cancelled_fetch_takes_nothing() {
    let (offer, _progress) = offer(&file(1000), SENDER);
    let stop = AtomicBool::new(false);
    stop.store(true, Ordering::Relaxed);
    assert_eq!(
        fetch(offer.link(), &RECEIVER, &stop),
        Err(FetchError::Cancelled)
    );
}

#[test]
fn an_offer_is_made_on_a_local_address_only() {
    let public = IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0));
    // Every interface is not an address a link may hold: no offer.
    assert!(Offer::start(public, Vec::new(), SENDER, |_| {}).is_err());
}

#[test]
fn the_link_of_an_offer_parses_back_and_names_its_listener() {
    let (offer, _progress) = offer(&[], SENDER);
    let text = offer.link().to_text();
    let parsed = Link::parse(text.expose()).expect("its own link");
    assert_eq!(&parsed, offer.link());
    assert_eq!(parsed.addr().ip(), LOOPBACK);
    assert!(parsed.addr().port() >= 1024);
}
