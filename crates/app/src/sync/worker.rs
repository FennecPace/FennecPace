//! The threads of the sync: one asks the server, one writes the files. Each does one thing after
//! the other and reports through a callback, so the driver's loop never waits for a slow network
//! or a slow disk. The threads start with their first job and end with the [`Worker`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use fennecpace_sync::merge::Outgoing;
use fennecpace_sync::password::Rules;
use fennecpace_sync::protocol::{
    Changes, ChangesRequest, Device, DeviceInfo, Key, MAX_MESSAGE_BYTES, MAX_RECORD_BYTES,
    PairingCode, Register, Registered, RemoveDevice, Session, SignIn, Trashed, UsePairing,
    WriteResponse, kind,
};
use serde::Serialize;

use super::client::{Client, Size};
use super::{
    Account, Answer, Content, Failure, FetchedRun, Gone, Item, Page, Place, Report, Restored,
    Secret, ServerRequest, Way, records,
};
use crate::model::history::RunInfo;
use crate::persist::runs::Runs;
use crate::persist::sync::{self, SyncFile};

/// A message is filled up to here, half of what a server takes: one that is not full costs
/// nothing, one that is too big would never get through.
const FULL: usize = MAX_MESSAGE_BYTES / 2;

/// A request without content.
#[derive(Serialize)]
struct Nothing {}

/// A job for the disk.
#[derive(Debug)]
enum Job {
    /// Write these runs to files of their own in this folder.
    Store(u64, PathBuf, Vec<FetchedRun>),
    /// Write the state, or (`None`) remove its file.
    Save(PathBuf, Option<Box<SyncFile>>),
    /// Say when everything before this is done.
    Flush(Sender<()>),
}

/// Where the reports go.
type Tell = Arc<dyn Fn(Report) + Send + Sync>;

/// The two threads.
pub struct Worker {
    tell: Tell,
    /// The settings folder, for [`sync::install`].
    dir: Option<PathBuf>,
    network: Option<Sender<(u64, ServerRequest)>>,
    disk: Option<Sender<Job>>,
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Worker")
    }
}

/// Starts `work` on a thread with a queue. Without a thread the sender leads nowhere, which its
/// first use tells.
fn thread<T: Send + 'static>(
    name: &str,
    work: impl FnOnce(Receiver<T>) + Send + 'static,
) -> Sender<T> {
    let (jobs, rx) = channel();
    if let Err(error) = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || work(rx))
    {
        eprintln!("fennecpace: no thread for the sync: {error}");
    }
    jobs
}

impl Worker {
    /// Nothing runs yet. `dir` is the settings folder; `tell` gets the reports, on the threads
    /// here.
    #[must_use]
    pub fn new(dir: Option<PathBuf>, tell: impl Fn(Report) + Send + Sync + 'static) -> Self {
        Self {
            tell: Arc::new(tell),
            dir,
            network: None,
            disk: None,
        }
    }

    /// Asks the server; the answer is a [`Report::Answer`] with this `number`.
    pub fn ask(&mut self, number: u64, request: ServerRequest) {
        let tell = Arc::clone(&self.tell);
        let dir = self.dir.clone();
        let network = self.network.get_or_insert_with(|| {
            thread(
                "fennecpace-sync",
                move |jobs: Receiver<(u64, ServerRequest)>| {
                    let mut server = None;
                    for (number, request) in jobs {
                        let answer = answer(&mut server, dir.as_deref(), request);
                        tell(Report::Answer(number, answer));
                    }
                },
            )
        });
        if network.send((number, request)).is_err() {
            self.network = None;
            (self.tell)(Report::Answer(number, Err(Failure::Broken)));
        }
    }

    /// Writes `runs` to files in `folder`; the answer is a [`Report::Stored`] with this
    /// `number`.
    pub fn store(&mut self, number: u64, folder: PathBuf, runs: Vec<FetchedRun>) {
        if !self.write(Job::Store(number, folder, runs)) {
            (self.tell)(Report::Stored(
                number,
                Err("no thread could be started".to_owned()),
            ));
        }
    }

    /// Writes the state to `path`, or (`None`) removes its file.
    pub fn save(&mut self, path: PathBuf, file: Option<Box<SyncFile>>) {
        self.write(Job::Save(path, file));
    }

    fn write(&mut self, job: Job) -> bool {
        let tell = Arc::clone(&self.tell);
        let disk = self
            .disk
            .get_or_insert_with(|| thread("fennecpace-sync-files", move |jobs| write(jobs, &tell)));
        let sent = disk.send(job).is_ok();
        if !sent {
            self.disk = None;
        }
        sent
    }

    /// Waits until everything given to the disk is written, `limit` at most.
    pub fn flush(&self, limit: Duration) {
        let Some(disk) = &self.disk else {
            return;
        };
        let (done, wait) = channel();
        if disk.send(Job::Flush(done)).is_ok() && wait.recv_timeout(limit).is_err() {
            eprintln!("fennecpace: the state of the sync was not written in time");
        }
    }
}

fn write(jobs: Receiver<Job>, tell: &Tell) {
    for job in jobs {
        match job {
            Job::Store(number, folder, runs) => {
                let stored = runs
                    .into_iter()
                    .map(|run| {
                        let path = Runs::synced_path(&folder, &run.info);
                        crate::persist::write_atomic(&path, run.text.as_bytes())
                            .map(|()| (run.info, path))
                            .map_err(|error| error.to_string())
                    })
                    .collect();
                tell(Report::Stored(number, stored));
            }
            Job::Save(path, file) => {
                let result = match &file {
                    Some(file) => sync::save(&path, file),
                    None => sync::remove(&path),
                };
                if let Err(error) = result {
                    tell(Report::NotSaved(error.to_string()));
                }
            }
            Job::Flush(done) => {
                // Whoever asked may have stopped waiting.
                let _ = done.send(());
            }
        }
    }
}

fn this_device(dir: Option<&Path>) -> DeviceInfo {
    let name = super::device_name();
    DeviceInfo {
        // With the name, so that two computers that share their settings folder stay two.
        install: dir
            .and_then(sync::install)
            .map(|install| format!("{install} {name}")),
        name,
        platform: super::PLATFORM.to_owned(),
    }
}

/// The client for `place`: the one of the last request, if it is the same.
fn client(server: &mut Option<Client>, place: Place) -> &Client {
    if server.as_ref().is_some_and(|s| *s.place() != place) {
        *server = None;
    }
    server.get_or_insert_with(|| Client::new(place))
}

fn answer(
    server: &mut Option<Client>,
    dir: Option<&Path>,
    request: ServerRequest,
) -> Result<Answer, Failure> {
    match request {
        ServerRequest::Connect(place, way) => {
            connect(client(server, place.clone()), dir, &place, way)
        }
        ServerRequest::Changes(account, since) => {
            let changes: Changes = client(server, account.place()).post(
                "/changes",
                Some(&account.token),
                &ChangesRequest { since },
                Size::Page,
            )?;
            Ok(Answer::Changes(Box::new(page(changes))))
        }
        ServerRequest::Write(account, epoch, items) => {
            write_some(client(server, account.place()), &account, &epoch, items)
        }
        ServerRequest::NewCode(account) => {
            let code: PairingCode = client(server, account.place()).post(
                "/pairing/new",
                Some(&account.token),
                &Nothing {},
                Size::Small,
            )?;
            Ok(Answer::Code(Secret::new(code.code), code.seconds))
        }
        ServerRequest::Devices(account) => {
            devices(client(server, account.place()), &account).map(Answer::Devices)
        }
        ServerRequest::RemoveDevice(account, id) => {
            remove(client(server, account.place()), &account, id)?;
            Ok(Answer::Removed)
        }
        ServerRequest::Leave(account) => {
            let client = client(server, account.place());
            if let Some(this) = devices(client, &account)?.into_iter().find(|d| d.this) {
                remove(client, &account, this.id)?;
            }
            Ok(Answer::Left)
        }
        ServerRequest::Trash(account) => {
            let mut all: Vec<Gone> = Vec::new();
            trash(client(server, account.place()), &account, |trashed| {
                all.extend(gone(trashed));
            })?;
            let mut gone = all;
            gone.sort_by_key(|gone| std::cmp::Reverse(gone.deleted_ms));
            Ok(Answer::Trash(gone))
        }
        ServerRequest::BringBack(account, key) => {
            let mut found = None;
            trash(client(server, account.place()), &account, |trashed| {
                if trashed.key == key {
                    found = Some(trashed);
                }
            })?;
            let found = found.ok_or(Failure::Gone)?;
            let back = match key.kind.as_str() {
                kind::RUN => fetched(&key, &found.body).map(|run| Restored::Run(Box::new(run))),
                _ => Some(Restored::Workout(found.body)),
            };
            back.map(|back| Answer::Back(key, back))
                .ok_or(Failure::Gone)
        }
    }
}

fn connect(
    client: &Client,
    dir: Option<&Path>,
    place: &Place,
    way: Way,
) -> Result<Answer, Failure> {
    let device = this_device(dir);
    let (session, recovery): (Session, _) = match way {
        Way::Code(code) => {
            let request = UsePairing {
                code: code.expose().to_owned(),
                device,
            };
            let session = client.post("/pairing/use", None, &request, Size::Small)?;
            (session, None)
        }
        Way::Password {
            username,
            password,
            digits,
        } => {
            let request = SignIn {
                username,
                password: password.expose().to_owned(),
                code: digits.map(|digits| digits.expose().to_owned()),
                device,
            };
            (client.post("/sign-in", None, &request, Size::Small)?, None)
        }
        Way::Join {
            invite,
            username,
            password,
        } => {
            let rules: Rules = client.post("/password-rules", None, &Nothing {}, Size::Small)?;
            if let Some(need) = rules.lacks(password.expose(), &username) {
                return Err(Failure::Password(need));
            }
            let request = Register {
                invite: invite.expose().to_owned(),
                username,
                password: password.expose().to_owned(),
                device,
            };
            let made: Registered = client.post("/register", None, &request, Size::Small)?;
            (made.session, Some(Secret::new(made.recovery)))
        }
    };
    let account = Account {
        address: place.address.clone(),
        fingerprint: place.fingerprint.map(|print| print.to_hex()),
        username: session.username,
        token: Secret::new(session.token),
    };
    Ok(Answer::Connected(Box::new(account), recovery))
}

fn devices(client: &Client, account: &Account) -> Result<Vec<Device>, Failure> {
    client.post("/devices", Some(&account.token), &Nothing {}, Size::Small)
}

fn remove(client: &Client, account: &Account, id: String) -> Result<(), Failure> {
    client
        .post::<serde::de::IgnoredAny>(
            "/devices/remove",
            Some(&account.token),
            &RemoveDevice { id },
            Size::Small,
        )
        .map(|_| ())
}

/// What was deleted lately, one by one: each comes with its content.
fn trash(client: &Client, account: &Account, each: impl FnMut(Trashed)) -> Result<(), Failure> {
    client.post_for_each("/trash", Some(&account.token), &Nothing {}, each)
}

/// The run of a record, if this version can read it.
fn fetched(key: &Key, body: &str) -> Option<FetchedRun> {
    let info = records::run(records::run_id(key)?, body)?;
    Some(FetchedRun {
        info,
        text: body.into(),
    })
}

/// Takes the runs out of a page.
fn page(mut changes: Changes) -> Page {
    let mut runs = BTreeMap::new();
    for record in &mut changes.records {
        if record.key.kind == kind::RUN
            && let Some(body) = &mut record.body
        {
            if let Some(run) = fetched(&record.key, body) {
                runs.insert(record.key.clone(), run);
            }
            *body = String::new();
        }
    }
    Page { changes, runs }
}

fn gone(trashed: Trashed) -> Option<Gone> {
    #[derive(serde::Deserialize)]
    struct Named {
        name: String,
    }
    let (name, run): (String, Option<RunInfo>) = match trashed.key.kind.as_str() {
        kind::WORKOUT => (
            serde_json::from_str::<Named>(&trashed.body).ok()?.name,
            None,
        ),
        kind::RUN => (
            String::new(),
            Some(records::run(records::run_id(&trashed.key)?, &trashed.body)?),
        ),
        _ => return None,
    };
    Some(Gone {
        key: trashed.key,
        deleted_ms: trashed.deleted_ms,
        name,
        run,
    })
}

/// A message of changes, ready to go out.
struct Message {
    body: String,
    /// The changes in it.
    sent: Vec<Outgoing>,
    /// Those that can never be sent.
    skipped: Vec<Key>,
}

/// Puts as many of `items` as fit into one message.
fn fill(epoch: &str, items: Vec<Item>) -> Result<Message, Failure> {
    let epoch = serde_json::to_string(epoch).map_err(|_| Failure::Broken)?;
    let mut body = format!("{{\"epoch\":{epoch},\"writes\":[");
    let (mut sent, mut skipped) = (Vec::new(), Vec::new());
    for Item { mut out, content } in items {
        let text = match content {
            Content::Deleted => None,
            Content::Text(text) => Some(text),
            // A run without a file: it could not be saved yet.
            Content::Run(_) => {
                skipped.push(out.key);
                continue;
            }
            Content::File(path) => match std::fs::read_to_string(&path) {
                Ok(text) => Some(text),
                Err(_) => {
                    skipped.push(out.key);
                    continue;
                }
            },
        };
        if text
            .as_ref()
            .is_some_and(|text| text.len() > MAX_RECORD_BYTES)
        {
            skipped.push(out.key);
            continue;
        }
        let write = serde_json::to_string(&out.with(text)).map_err(|_| Failure::Broken)?;
        // Counted as it goes out: JSON in JSON grows by its quotes.
        if epoch.len() + write.len() > MAX_MESSAGE_BYTES - 64 {
            skipped.push(out.key);
            continue;
        }
        if !sent.is_empty() {
            if body.len() + write.len() > FULL {
                break;
            }
            body.push(',');
        }
        body.push_str(&write);
        sent.push(out);
    }
    body.push_str("]}");
    Ok(Message {
        body,
        sent,
        skipped,
    })
}

/// Sends as many of `items` as fit into one message.
fn write_some(
    client: &Client,
    account: &Account,
    epoch: &str,
    items: Vec<Item>,
) -> Result<Answer, Failure> {
    let Message {
        body,
        sent,
        skipped,
    } = fill(epoch, items)?;
    let results = if sent.is_empty() {
        Vec::new()
    } else {
        client
            .post_bytes::<WriteResponse>(
                "/write",
                Some(&account.token),
                body.as_bytes(),
                Size::Page,
            )?
            .results
    };
    Ok(Answer::Written {
        sent,
        results,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use fennecpace_core::session::RunId;
    use fennecpace_sync::merge::{Local, State};
    use fennecpace_sync::protocol::WriteRequest;

    use super::*;

    const EPOCH: &str = "one.1";

    fn item(id: &str, content: Content) -> Item {
        let local = Local::from([(Key::new(kind::WORKOUT, id), String::new())]);
        let out = State::default()
            .outgoing(&local, 1)
            .pop()
            .expect("a change");
        Item { out, content }
    }

    fn text(id: &str, text: String) -> Item {
        item(id, Content::Text(text))
    }

    fn filled(items: Vec<Item>) -> Message {
        fill(EPOCH, items).expect("filled")
    }

    fn sent(message: &Message) -> Vec<&str> {
        message.sent.iter().map(|out| out.key.id.as_str()).collect()
    }

    fn skipped(message: &Message) -> Vec<&str> {
        message.skipped.iter().map(|key| key.id.as_str()).collect()
    }

    #[test]
    fn a_message_is_the_request_the_server_reads() {
        let message = filled(vec![
            text("a", "say \"hi\"".to_owned()),
            item("b", Content::Deleted),
        ]);
        let request: WriteRequest = serde_json::from_str(&message.body).expect("a request");
        assert_eq!(request.epoch, EPOCH);
        let writes: Vec<_> = request
            .writes
            .iter()
            .map(|write| (write.key.id.as_str(), write.body.as_deref()))
            .collect();
        assert_eq!(writes, [("a", Some("say \"hi\"")), ("b", None)]);
        assert_eq!(sent(&message), ["a", "b"]);
    }

    #[test]
    fn a_message_is_filled_up_to_half_and_the_rest_waits() {
        let both = |more: usize| {
            filled(vec![
                text("a", "first".to_owned()),
                text("b", "x".repeat(more)),
            ])
        };
        // What the limit counts: all but the two characters that end the message, and the comma.
        let room = FULL - (both(0).body.len() - 3);
        let full = both(room);
        assert_eq!(sent(&full), ["a", "b"]);
        let over = both(room + 1);
        assert_eq!(sent(&over), ["a"]);
        assert!(over.skipped.is_empty(), "it goes with the next message");
    }

    #[test]
    fn a_record_of_the_longest_length_goes_alone_and_a_longer_one_never() {
        let two = |length: usize| {
            filled(vec![
                text("big", "x".repeat(length)),
                text("small", String::new()),
            ])
        };
        let longest = two(MAX_RECORD_BYTES);
        assert_eq!(sent(&longest), ["big"]);
        assert!(longest.skipped.is_empty());
        let longer = two(MAX_RECORD_BYTES + 1);
        assert_eq!(sent(&longer), ["small"], "it holds up nothing");
        assert_eq!(skipped(&longer), ["big"]);
    }

    #[test]
    fn a_record_that_json_makes_too_long_is_skipped() {
        let epoch = serde_json::to_string(EPOCH).expect("json").len();
        let around =
            filled(vec![text("a", String::new())]).body.len() - filled(Vec::new()).body.len();
        // Every quote takes two bytes in the message.
        let room = MAX_MESSAGE_BYTES - 64 - epoch - around;
        let quotes = |more: usize| "\"".repeat(room / 2) + &"x".repeat(room % 2 + more);
        assert!(quotes(1).len() <= MAX_RECORD_BYTES, "not too long as it is");
        let fits = filled(vec![text("a", quotes(0))]);
        assert_eq!(sent(&fits), ["a"]);
        assert!(fits.body.len() <= MAX_MESSAGE_BYTES);
        let over = filled(vec![text("a", quotes(1))]);
        assert!(over.sent.is_empty());
        assert_eq!(skipped(&over), ["a"]);
    }

    #[test]
    fn a_run_without_a_file_is_skipped() {
        let missing = crate::test_dir::temp_dir("sync-worker").join("missing.json");
        let message = filled(vec![
            item("unsaved", Content::Run(RunId::from_u128(1))),
            item("missing", Content::File(missing)),
            text("a", String::new()),
        ]);
        assert_eq!(skipped(&message), ["unsaved", "missing"]);
        assert_eq!(sent(&message), ["a"]);
    }

    #[test]
    fn with_nothing_to_send_no_server_is_asked() {
        // A request to this address would be an error.
        let account = Account {
            address: "http://nas.local".to_owned(),
            fingerprint: None,
            username: "ada".to_owned(),
            token: Secret::new("t"),
        };
        let client = Client::new(account.place());
        assert_eq!(
            write_some(&client, &account, EPOCH, Vec::new()),
            Ok(Answer::Written {
                sent: Vec::new(),
                results: Vec::new(),
                skipped: Vec::new(),
            })
        );
    }
}
