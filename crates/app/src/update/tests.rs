//! The updater's I/O against a local fake server on 127.0.0.1 (plain HTTP is allowed only
//! there, and only with the test override of the feed).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fennecpace_update::checker::{CheckError, Failure};
use fennecpace_update::release::Asset;
use fennecpace_update::url::Policy;
use fennecpace_update::{Effect, sums};

use super::{Client, HttpError, Installer, Report, Updates, check, download};

/// One canned answer: raw status line and headers, then the body. `cut`: the connection
/// closes after this many body bytes. `delay`: waits this long first.
#[derive(Clone, Default)]
struct Answer {
    head: String,
    body: Vec<u8>,
    cut: Option<usize>,
    delay: Duration,
}

fn ok(body: &[u8]) -> Answer {
    Answer {
        head: format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n", body.len()),
        body: body.to_vec(),
        ..Answer::default()
    }
}

fn status(code: u16, extra: &str) -> Answer {
    Answer {
        head: format!("HTTP/1.1 {code} X\r\nContent-Length: 0\r\n{extra}"),
        ..Answer::default()
    }
}

fn redirect(to: &str) -> Answer {
    status(302, &format!("Location: {to}\r\n"))
}

/// A server on 127.0.0.1 answering by path; unknown paths get 404. Runs until the test ends.
struct Server {
    port: u16,
}

impl Server {
    fn start(routes: Vec<(String, Answer)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let routes = routes.clone();
                std::thread::spawn(move || serve(stream, &routes));
            }
        });
        Self { port }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn policy(&self) -> Policy {
        Policy::from_env(Some(&self.url("")))
    }

    fn client(&self) -> Client {
        Client::new(self.policy(), "FennecPace/test".to_owned())
    }
}

fn serve(stream: TcpStream, routes: &[(String, Answer)]) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    let mut ua_ok = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        // Only the generic agent and no cookie or authorization.
        assert!(!lower.starts_with("cookie:"), "{line}");
        assert!(!lower.starts_with("authorization:"), "{line}");
        if lower.starts_with("user-agent: fennecpace/") {
            ua_ok = true;
        }
    }
    assert!(ua_ok, "a generic User-Agent is sent");
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let answer = routes
        .iter()
        .find(|(p, _)| *p == path)
        .map_or_else(|| status(404, ""), |(_, a)| a.clone());
    std::thread::sleep(answer.delay);
    let mut stream = stream;
    let body = answer.cut.map_or(&answer.body[..], |n| &answer.body[..n]);
    let _ = stream.write_all(format!("{}Connection: close\r\n\r\n", answer.head).as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-update-io-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

const NAME: &str = "fennecpace-0.7.2-linux-x86_64.tar.gz";
const CONTENT: &[u8] = b"the new program, compressed";

fn sums_text() -> String {
    format!(
        "{}  other.zip\n{}  {NAME}\n",
        sums::hex(&sums::of(b"x")),
        sums::hex(&sums::of(CONTENT))
    )
}

fn assets(server: &Server, path: &str, size: u64) -> (Asset, Asset) {
    (
        Asset {
            name: NAME.to_owned(),
            url: server.url(&format!("{path}/{NAME}")),
            size,
        },
        Asset {
            name: "SHA256SUMS".to_owned(),
            url: server.url("/dl/SHA256SUMS"),
            size: 0,
        },
    )
}

fn release_json(server: &Server) -> String {
    format!(
        r#"{{"tag_name":"v0.7.2","html_url":"{}","assets":[{{"name":"{NAME}","size":{},"browser_download_url":"{}"}}]}}"#,
        server.url("/page"),
        CONTENT.len(),
        server.url(&format!("/dl/{NAME}"))
    )
}

const LATEST: &str = "/repos/Dardrai/FennecPace/releases/latest";

#[test]
fn a_release_is_read_from_the_feed() {
    let mut server = Server::start(Vec::new());
    let body = release_json(&server);
    server = Server::start(vec![(LATEST.to_owned(), ok(body.as_bytes()))]);
    let found = check(&server.client(), &server.policy().latest_url(), false)
        .expect("checked")
        .expect("a release");
    assert_eq!(found.tag, "v0.7.2");
}

#[test]
fn no_release_is_no_update_and_no_error() {
    let server = Server::start(Vec::new());
    assert_eq!(
        check(&server.client(), &server.policy().latest_url(), false),
        Ok(None)
    );
}

#[test]
fn a_rate_limit_is_reported_with_its_wait() {
    let server = Server::start(vec![(
        LATEST.to_owned(),
        status(403, "Retry-After: 120\r\nx-ratelimit-remaining: 0\r\n"),
    )]);
    assert_eq!(
        check(&server.client(), &server.policy().latest_url(), false),
        Err(CheckError::RateLimited {
            retry_after: Some(Duration::from_secs(120))
        })
    );
    let broken = Server::start(vec![(LATEST.to_owned(), ok(b"{\"tag_name\":"))]);
    assert_eq!(
        check(&broken.client(), &broken.policy().latest_url(), false),
        Err(CheckError::Failed)
    );
}

#[test]
fn a_download_follows_a_redirect_to_an_allowed_host_and_is_checked() {
    let store = Server::start(vec![(format!("/blob/{NAME}"), ok(CONTENT))]);
    let server = Server::start(vec![
        (
            format!("/dl/{NAME}"),
            redirect(&store.url(&format!("/blob/{NAME}"))),
        ),
        ("/dl/SHA256SUMS".to_owned(), ok(sums_text().as_bytes())),
    ]);
    let dir = temp_dir("redirect");
    let (file, sums) = assets(&server, "/dl", CONTENT.len() as u64);
    let mut seen = 0;
    let path = download(&server.client(), &file, &sums, &dir, &mut |n| seen = n).expect("ok");
    assert_eq!(std::fs::read(&path).expect("read"), CONTENT);
    assert_eq!(seen, CONTENT.len() as u64);
    assert!(!dir.join(format!("{NAME}.part")).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_redirect_to_a_foreign_host_is_refused() {
    for target in ["https://example.com/x", "http://example.com/x"] {
        let server = Server::start(vec![(format!("/dl/{NAME}"), redirect(target))]);
        let result = server
            .client()
            .fetch(&server.url(&format!("/dl/{NAME}")), "*/*", 100);
        assert!(matches!(result, Err(HttpError::Refused(_))), "{target}");
    }
}

#[test]
fn plain_http_is_refused_outside_the_test_server() {
    let server = Server::start(vec![("/x".to_owned(), ok(b"x"))]);
    // The production policy never allows plain HTTP, not even to this machine.
    let client = Client::new(Policy::default(), "FennecPace/test".to_owned());
    assert!(matches!(
        client.fetch(&server.url("/x"), "*/*", 100),
        Err(HttpError::Refused(_))
    ));
}

#[test]
fn a_damaged_download_leaves_nothing_behind() {
    let server = Server::start(vec![
        (format!("/dl/{NAME}"), ok(b"something else entirely!!!!")),
        ("/dl/SHA256SUMS".to_owned(), ok(sums_text().as_bytes())),
    ]);
    let dir = temp_dir("damaged");
    let (file, sums) = assets(&server, "/dl", CONTENT.len() as u64);
    assert_eq!(
        download(&server.client(), &file, &sums, &dir, &mut |_| {}),
        Err(Failure::Damaged)
    );
    assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cut_or_oversized_download_is_damaged() {
    let mut cut = ok(CONTENT);
    cut.cut = Some(5);
    let server = Server::start(vec![
        (format!("/cut/{NAME}"), cut),
        (format!("/big/{NAME}"), ok(&[CONTENT, CONTENT].concat())),
        ("/dl/SHA256SUMS".to_owned(), ok(sums_text().as_bytes())),
    ]);
    let dir = temp_dir("cut");
    for path in ["/cut", "/big"] {
        let (file, sums) = assets(&server, path, CONTENT.len() as u64);
        assert_eq!(
            download(&server.client(), &file, &sums, &dir, &mut |_| {}),
            Err(Failure::Damaged),
            "{path}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_missing_from_the_sums_is_damaged() {
    let server = Server::start(vec![
        (format!("/dl/{NAME}"), ok(CONTENT)),
        ("/dl/SHA256SUMS".to_owned(), ok(b"no lines for it\n")),
    ]);
    let dir = temp_dir("unlisted");
    let (file, sums) = assets(&server, "/dl", CONTENT.len() as u64);
    assert_eq!(
        download(&server.client(), &file, &sums, &dir, &mut |_| {}),
        Err(Failure::Damaged)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[derive(Debug)]
struct NoInstall;

impl Installer for NoInstall {
    fn kind(&self) -> fennecpace_update::Kind {
        fennecpace_update::Kind::LinuxArchive
    }
    fn staging(&self) -> Option<PathBuf> {
        None
    }
    fn apply(&self, _: &std::path::Path, _: &str, _: &str) -> Result<(), Failure> {
        Err(Failure::Failed)
    }
    fn open_page(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn restart(&self) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn a_slow_server_blocks_nothing() {
    let mut slow = ok(b"{}");
    slow.delay = Duration::from_secs(3);
    let server = Server::start(vec![(LATEST.to_owned(), slow)]);
    let updates = Updates::with_policy(Arc::new(NoInstall), server.policy());
    let (tx, rx) = std::sync::mpsc::channel();
    let started = Instant::now();
    updates.spawn(
        Effect::Check {
            url: server.policy().latest_url(),
            list: false,
        },
        move |report| {
            let _ = tx.send(report);
        },
    );
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "spawn returns at once"
    );
    // The answer still comes, later, on the updater's thread.
    let report = rx.recv_timeout(Duration::from_secs(20)).expect("answered");
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(report, Report::Checked(Err(CheckError::Failed)));
}

/// The real feed over HTTPS (bundled roots, ring). Needs the network; run with `--ignored`.
/// While the repository is private (or has no release) the answer is "no release".
#[test]
#[ignore = "needs the network"]
fn the_real_feed_answers_over_https() {
    let client = Client::new(Policy::default(), "FennecPace/test".to_owned());
    let result = check(&client, &Policy::default().latest_url(), false);
    assert!(
        matches!(result, Ok(_) | Err(CheckError::RateLimited { .. })),
        "{result:?}"
    );
}
