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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fennecpace_update::checker::{CheckError, Failure};
use fennecpace_update::release::Asset;
use fennecpace_update::signature::PublicKey;
use fennecpace_update::signature::testing::Signer;
use fennecpace_update::url::Policy;
use fennecpace_update::{Effect, sums};

use super::{Client, HttpError, Installer, Report, SignedSums, Updates, check, download};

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
    crate::test_dir::temp_dir(&format!("update-io-{tag}"))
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

/// The key the test releases are signed with, and another one.
const SEED: u8 = 7;
const FOREIGN_SEED: u8 = 8;

fn keys() -> &'static [PublicKey] {
    static KEYS: std::sync::OnceLock<[PublicKey; 1]> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| [Signer::new(SEED).public()])
}

/// The route of a `SHA256SUMS.asc`: `sums` signed with the key of `seed`.
fn signature_of(sums: &[u8], seed: u8) -> (String, Answer) {
    (
        "/dl/SHA256SUMS.asc".to_owned(),
        ok(Signer::new(seed).sign(sums).as_bytes()),
    )
}

/// The routes of the test release's sums and their signature.
fn signed_sums() -> [(String, Answer); 2] {
    let sums = sums_text();
    [
        ("/dl/SHA256SUMS".to_owned(), ok(sums.as_bytes())),
        signature_of(sums.as_bytes(), SEED),
    ]
}

/// The file at `path` of `size` bytes, and the release's sums and signature under `/dl`.
struct Files {
    file: Asset,
    sums: Asset,
    signature: Asset,
}

impl Files {
    fn new(server: &Server, path: &str, size: u64) -> Self {
        let small = |name: &str| Asset {
            name: name.to_owned(),
            url: server.url(&format!("/dl/{name}")),
            size: 0,
        };
        Self {
            file: Asset {
                name: NAME.to_owned(),
                url: server.url(&format!("{path}/{NAME}")),
                size,
            },
            sums: small("SHA256SUMS"),
            signature: small("SHA256SUMS.asc"),
        }
    }

    fn download(
        &self,
        server: &Server,
        dir: &Path,
        progress: &mut dyn FnMut(u64),
    ) -> Result<PathBuf, Failure> {
        let from = SignedSums {
            sums: &self.sums,
            signature: &self.signature,
            keys: keys(),
        };
        download(&server.client(), &self.file, &from, dir, progress).map(|(path, _)| path)
    }
}

fn release_json(server: &Server) -> String {
    format!(
        r#"{{"tag_name":"v0.7.2","html_url":"{}","assets":[{{"name":"{NAME}","size":{},"browser_download_url":"{}"}}]}}"#,
        server.url("/page"),
        CONTENT.len(),
        server.url(&format!("/dl/{NAME}"))
    )
}

const LATEST: &str = "/repos/FennecPace/FennecPace/releases/latest";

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
    let server = Server::start(
        vec![(
            format!("/dl/{NAME}"),
            redirect(&store.url(&format!("/blob/{NAME}"))),
        )]
        .into_iter()
        .chain(signed_sums())
        .collect(),
    );
    let dir = temp_dir("redirect");
    let files = Files::new(&server, "/dl", CONTENT.len() as u64);
    let mut seen = 0;
    let path = files
        .download(&server, &dir, &mut |n| seen = n)
        .expect("ok");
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
    let server = Server::start(
        vec![(format!("/dl/{NAME}"), ok(b"something else entirely!!!!"))]
            .into_iter()
            .chain(signed_sums())
            .collect(),
    );
    let dir = temp_dir("damaged");
    let files = Files::new(&server, "/dl", CONTENT.len() as u64);
    assert_eq!(
        files.download(&server, &dir, &mut |_| {}),
        Err(Failure::Damaged)
    );
    assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cut_or_oversized_download_is_damaged() {
    let mut cut = ok(CONTENT);
    cut.cut = Some(5);
    let server = Server::start(
        vec![
            (format!("/cut/{NAME}"), cut),
            (format!("/big/{NAME}"), ok(&[CONTENT, CONTENT].concat())),
        ]
        .into_iter()
        .chain(signed_sums())
        .collect(),
    );
    let dir = temp_dir("cut");
    for path in ["/cut", "/big"] {
        let files = Files::new(&server, path, CONTENT.len() as u64);
        assert_eq!(
            files.download(&server, &dir, &mut |_| {}),
            Err(Failure::Damaged),
            "{path}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Counts as proof that the big file was never asked for: its route does not exist, which
/// would be `Failure::Failed`, not `Damaged`.
#[test]
fn sums_signed_by_a_foreign_key_are_refused_before_the_file_is_fetched() {
    let sums = sums_text();
    let server = Server::start(vec![
        ("/dl/SHA256SUMS".to_owned(), ok(sums.as_bytes())),
        signature_of(sums.as_bytes(), FOREIGN_SEED),
    ]);
    let dir = temp_dir("foreign");
    let files = Files::new(&server, "/dl", CONTENT.len() as u64);
    assert_eq!(
        files.download(&server, &dir, &mut |_| {}),
        Err(Failure::Damaged)
    );
    assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sums_changed_after_signing_are_refused() {
    let signed = sums_text();
    // The attacker's file and its sum in the list; the signature is the real one.
    let forged = format!(
        "{}  {NAME}\n",
        sums::hex(&sums::of(b"something else entirely!!!!"))
    );
    let server = Server::start(vec![
        (format!("/dl/{NAME}"), ok(b"something else entirely!!!!")),
        ("/dl/SHA256SUMS".to_owned(), ok(forged.as_bytes())),
        signature_of(signed.as_bytes(), SEED),
    ]);
    let dir = temp_dir("forged");
    let files = Files::new(&server, "/dl", CONTENT.len() as u64);
    assert_eq!(
        files.download(&server, &dir, &mut |_| {}),
        Err(Failure::Damaged)
    );
    assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_release_without_a_signature_file_is_not_installed() {
    let server = Server::start(vec![
        (format!("/dl/{NAME}"), ok(CONTENT)),
        ("/dl/SHA256SUMS".to_owned(), ok(sums_text().as_bytes())),
    ]);
    let dir = temp_dir("unsigned");
    let files = Files::new(&server, "/dl", CONTENT.len() as u64);
    assert_eq!(
        files.download(&server, &dir, &mut |_| {}),
        Err(Failure::Failed)
    );
    assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_signature_file_that_is_no_signature_or_too_big_is_refused() {
    for (tag, body) in [
        ("text", b"not a signature\n".to_vec()),
        ("binary", vec![0xff; 16]),
        ("big", vec![b'A'; 5000]),
    ] {
        let server = Server::start(vec![
            (format!("/dl/{NAME}"), ok(CONTENT)),
            ("/dl/SHA256SUMS".to_owned(), ok(sums_text().as_bytes())),
            ("/dl/SHA256SUMS.asc".to_owned(), ok(&body)),
        ]);
        let dir = temp_dir(tag);
        let files = Files::new(&server, "/dl", CONTENT.len() as u64);
        assert_eq!(
            files.download(&server, &dir, &mut |_| {}),
            Err(Failure::Damaged),
            "{tag}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_app_trusts_the_project_keys_unless_a_test_says_otherwise() {
    let server = Server::start(vec![]);
    let updates = Updates::with_policy(Arc::new(NoInstall), server.policy());
    assert_eq!(updates.keys, fennecpace_update::signature::RELEASE_KEYS);
    assert_eq!(updates.trusting(keys()).keys, keys());
}

#[test]
fn a_file_missing_from_the_sums_is_damaged() {
    let server = Server::start(vec![
        (format!("/dl/{NAME}"), ok(CONTENT)),
        ("/dl/SHA256SUMS".to_owned(), ok(b"no lines for it\n")),
        signature_of(b"no lines for it\n", SEED),
    ]);
    let dir = temp_dir("unlisted");
    let files = Files::new(&server, "/dl", CONTENT.len() as u64);
    assert_eq!(
        files.download(&server, &dir, &mut |_| {}),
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

/// Counts what it is asked to put in place.
#[derive(Debug)]
struct Counting {
    dir: PathBuf,
    applied: std::sync::atomic::AtomicUsize,
}

impl Installer for Counting {
    fn kind(&self) -> fennecpace_update::Kind {
        fennecpace_update::Kind::LinuxArchive
    }
    fn staging(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
    fn apply(&self, _: &Path, _: &str, _: &str) -> Result<(), Failure> {
        self.applied
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    fn open_page(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn restart(&self) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn only_the_checked_download_is_applied_and_only_unchanged() {
    let server = Server::start(
        vec![(format!("/dl/{NAME}"), ok(CONTENT))]
            .into_iter()
            .chain(signed_sums())
            .collect(),
    );
    let dir = temp_dir("apply");
    let installer = Arc::new(Counting {
        dir: dir.clone(),
        applied: std::sync::atomic::AtomicUsize::new(0),
    });
    let updates = Updates::with_policy(
        Arc::clone(&installer) as Arc<dyn Installer>,
        server.policy(),
    )
    .trusting(keys());
    let last = |effect: Effect| updates.perform(effect, &|_| {});
    let apply = |staged: &Path| {
        last(Effect::Apply {
            staged: staged.to_path_buf(),
            name: NAME.to_owned(),
            label: "0.7.2".to_owned(),
        })
    };
    // A file nobody checked.
    let foreign = dir.join("foreign");
    std::fs::write(&foreign, CONTENT).expect("foreign");
    assert_eq!(apply(&foreign), Report::Applied(Err(Failure::Damaged)));

    let files = Files::new(&server, "/dl", CONTENT.len() as u64);
    let download = Effect::Download {
        file: files.file,
        sums: files.sums,
        signature: files.signature,
        label: "0.7.2".to_owned(),
    };
    let staged = dir.join(NAME);
    assert_eq!(
        last(download.clone()),
        Report::Downloaded(Ok(staged.clone()))
    );
    // Changed while it waited.
    std::fs::write(&staged, b"something else entirely!!!!").expect("changed");
    assert_eq!(apply(&staged), Report::Applied(Err(Failure::Damaged)));
    assert!(!staged.exists());
    let count = || installer.applied.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(count(), 0);

    assert_eq!(last(download), Report::Downloaded(Ok(staged.clone())));
    assert_eq!(apply(&staged), Report::Applied(Ok(())));
    assert_eq!(count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An installer that breaks down.
#[derive(Debug)]
struct Breaks;

impl Installer for Breaks {
    fn kind(&self) -> fennecpace_update::Kind {
        fennecpace_update::Kind::ReadOnly
    }

    fn staging(&self) -> Option<PathBuf> {
        None
    }

    fn apply(&self, _: &Path, _: &str, _: &str) -> Result<(), Failure> {
        panic!("on purpose")
    }

    fn open_page(&self, _: &str) -> Result<(), String> {
        panic!("on purpose")
    }

    fn restart(&self) -> Result<(), String> {
        panic!("on purpose")
    }
}

#[test]
fn an_installer_that_panics_still_reports_a_failure() {
    let updates = Updates::with_policy(Arc::new(Breaks), Policy::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let report = move |report| {
        let _ = tx.send(report);
    };
    let last = || rx.recv_timeout(Duration::from_secs(10)).expect("a report");
    updates.spawn(Effect::Restart, report.clone());
    assert!(matches!(last(), Report::Restarted(Err(_))));
    updates.open_discord(report);
    assert!(matches!(last(), Report::PageFailed(_)));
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
