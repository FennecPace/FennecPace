//! Whole devices (the driver, the model, the store, the threads of the sync) against the real
//! server, over HTTPS on this machine.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use fennecpace_server::{api, backup, manage::Manage, store::Store as ServerStore, tls};
use fennecpace_sync::link::{Fingerprint, Link, Purpose};

use super::tests::{NoExport, RUN};
use super::*;
use crate::model::settings::Settings;
use crate::model::sync::{Form, FormWay, SyncIntent};
use crate::model::view::{SyncError, SyncPage};
use crate::model::workout_share::ShareIntent;
use crate::persist::Loaded;
use crate::sync::Secret;
use crate::test_dir::temp_dir;
use crate::transfer::link::LinkText;

const SETUP: &str = "SETUPCODE";
const PASSWORD: &str = "Two bananas & 1 kiwi";
const DATABASE: &str = "fennecpace.db";
/// Far more than anything here takes.
const PATIENCE: Duration = Duration::from_secs(40);

/// A server with its data in `dir`, on the same address whenever it is started. The address of
/// this machine is one no other test uses: a port alone could go to another one's server while
/// this one is stopped.
struct Server {
    dir: PathBuf,
    host: Ipv4Addr,
    port: u16,
    running: Option<(Handle<std::net::SocketAddr>, std::thread::JoinHandle<()>)>,
    fingerprint: Fingerprint,
}

impl Server {
    fn new() -> Self {
        let dir = temp_dir("sync-server");
        static LAST: AtomicU8 = AtomicU8::new(1);
        let host = Ipv4Addr::new(127, 0, 0, LAST.fetch_add(1, Ordering::Relaxed) + 1);
        let port = TcpListener::bind((host, 0))
            .and_then(|l| l.local_addr())
            .expect("a port")
            .port();
        let mut server = Self {
            fingerprint: tls::identity(&dir).expect("certificate").fingerprint,
            dir,
            host,
            port,
            running: None,
        };
        server.start();
        server
    }

    fn start(&mut self) {
        let identity = tls::identity(&self.dir).expect("certificate");
        self.fingerprint = identity.fingerprint;
        let store = ServerStore::open(&self.dir.join(DATABASE)).expect("store");
        let app = api::router(api::Shared::new(store, SETUP, Manage::default()));
        let deadline = Instant::now() + PATIENCE;
        let listener = loop {
            match TcpListener::bind((self.host, self.port)) {
                Ok(listener) => break listener,
                Err(error) if Instant::now() > deadline => panic!("no port: {error}"),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        listener.set_nonblocking(true).expect("nonblocking");
        let handle = Handle::new();
        let stop = handle.clone();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Runtime::new()
                .expect("runtime")
                .block_on(async {
                    axum_server::from_tcp_rustls(
                        listener,
                        RustlsConfig::from_config(identity.config),
                    )
                    .expect("listening")
                    .handle(handle)
                    .serve(app.into_make_service())
                    .await
                    .expect("served");
                });
        });
        self.running = Some((stop, thread));
    }

    fn stop(&mut self) {
        if let Some((handle, thread)) = self.running.take() {
            handle.shutdown();
            thread.join().expect("the server ends");
        }
    }

    fn address(&self) -> String {
        format!("https://{}:{}", self.host, self.port)
    }

    fn link(&self, purpose: Purpose, code: &str) -> LinkText {
        let link = Link {
            purpose,
            code: code.to_owned(),
            fingerprint: Some(self.fingerprint),
            address: self.address(),
        };
        LinkText::new(link.to_text())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some((handle, _)) = self.running.take() {
            handle.shutdown();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

type Shown = Arc<(Mutex<Option<View>>, Condvar)>;

/// One device: the app without its window.
struct Device {
    dir: PathBuf,
    shown: Shown,
    messages: UnboundedSender<Message>,
    driver: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}

impl Device {
    fn new() -> Self {
        Self::with(Settings::default())
    }

    fn with(settings: Settings) -> Self {
        let dir = temp_dir("sync-device");
        Store::new(Some(dir.join("settings.json")))
            .save(&crate::model::tests::agreed(settings))
            .expect("saved");
        Self::start(dir)
    }

    /// Starts the app on a folder, as `attach` does.
    fn start(dir: PathBuf) -> Self {
        let shown = Shown::default();
        let (messages, inbox) = mpsc::unbounded_channel();
        let mut store = Store::new(Some(dir.join("settings.json")));
        let (settings, _) = store.load();
        let (workouts, _) = store.load_workouts();
        let (available, file, lock) = crate::open_sync(&mut store);
        let app = App::new(settings, None)
            .with_workouts(workouts)
            .with_sync(available, file);
        let push = {
            let shown = Arc::clone(&shown);
            move |view: View| {
                *shown.0.lock().expect("lock") = Some(view);
                shown.1.notify_all();
            }
        };
        let driver = std::thread::spawn(move || {
            let _lock = lock;
            let audio = Audio {
                player: Box::new(crate::sound::Silent),
                voice: crate::speech::Voice::new(Arc::new(crate::speech::NoSpeech)),
                pod: crate::foot_pod::Pod::new(Arc::new(crate::foot_pod::NoFootPod)),
            };
            run(
                app,
                store,
                inbox,
                push,
                audio,
                Arc::new(NoExport),
                Folders::default(),
            )
        });
        Self {
            dir,
            shown,
            messages,
            driver: Some(driver),
        }
    }

    fn quit(&mut self) {
        if let Some(driver) = self.driver.take() {
            self.messages.send(Message::Quit).expect("the driver runs");
            driver.join().expect("no panic").expect("a runtime");
        }
    }

    fn restart(mut self) -> Self {
        self.quit();
        Self::start(self.dir.clone())
    }

    fn does(&self, intent: UiIntent) {
        self.messages
            .send(Message::Ui(intent))
            .expect("the driver runs");
    }

    fn sync(&self, intent: SyncIntent) {
        self.does(UiIntent::Sync(intent));
    }

    /// Waits until the view is so.
    fn until(&self, what: &str, is: impl Fn(&View) -> bool) -> View {
        let deadline = Instant::now() + PATIENCE;
        let mut view = self.shown.0.lock().expect("lock");
        loop {
            if let Some(view) = view.as_ref().filter(|view| is(view)) {
                return view.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "never: {what}; the sync says {:?}",
                view.as_ref().map(|view| &view.sync)
            );
            view = self.shown.1.wait_timeout(view, left).expect("lock").0;
        }
    }

    /// Asks for a sync again and again until what is on the disk is so.
    fn syncs_until(&self, what: &str, is: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !is(self) {
            assert!(
                Instant::now() < deadline,
                "never: {what}; {:?} {:?}, the sync says {:?}",
                self.workouts(),
                self.runs(),
                self.shown.0.lock().expect("lock").as_ref().map(|v| &v.sync)
            );
            self.sync(SyncIntent::Now);
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    /// The names of the workouts on the disk, sorted.
    fn workouts(&self) -> Vec<String> {
        let mut names: Vec<String> = Store::new(Some(self.dir.join("settings.json")))
            .load_workouts()
            .0
            .into_iter()
            .map(|w| w.name)
            .collect();
        names.sort();
        names
    }

    fn runs(&self) -> usize {
        std::fs::read_dir(self.dir.join(crate::persist::runs::DIR_NAME))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
            .count()
    }

    fn settings(&self) -> Settings {
        match crate::persist::load(&self.dir.join("settings.json")) {
            Loaded::Read(settings) => settings,
            other => panic!("no settings: {other:?}"),
        }
    }

    fn adds_workout(&self, name: &str) {
        let before = self.until("a list", |_| true).workouts.workouts.len();
        self.does(UiIntent::NewWorkout);
        self.renames(before, name);
    }

    fn renames(&self, index: usize, name: &str) {
        let index = i32::try_from(index).expect("small");
        self.does(UiIntent::SelectWorkout(index));
        self.does(UiIntent::RenameWorkout(index, name.to_owned()));
        self.does(UiIntent::SaveWorkout);
        self.stored(name, true);
    }

    fn deletes_workout(&self, name: &str) {
        let view = self.until("the workout", |view| {
            view.workouts.workouts.iter().any(|w| w.name == name)
        });
        let index = view.workouts.workouts.iter().position(|w| w.name == name);
        let index = i32::try_from(index.expect("listed")).expect("small");
        self.does(UiIntent::DeleteWorkout(index));
        self.stored(name, false);
    }

    fn stored(&self, name: &str, is: bool) {
        let deadline = Instant::now() + PATIENCE;
        while self.workouts().iter().any(|w| w == name) != is {
            assert!(Instant::now() < deadline, "not stored: {name}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn opens_run(&self) {
        let file = self.dir.join("coach.fprun");
        std::fs::write(&file, RUN).expect("written");
        let open = ShareIntent::Opened(crate::handoff::picked(file));
        self.does(UiIntent::WorkoutShare(open));
        self.until("the run", |view| view.history.runs.len() == 1);
    }

    /// Makes the first account of a server.
    fn registers(&self, server: &Server, code: &str) {
        self.sync(SyncIntent::Open);
        self.sync(SyncIntent::Connect(Form {
            way: FormWay::Link,
            link: server.link(Purpose::Invite, code),
            ..Form::default()
        }));
        let filled = self.until("the form is filled in", |view| {
            view.sync.fill_address == server.address() && !view.sync.fill_code.is_empty()
        });
        self.sync(SyncIntent::Connect(Form {
            way: FormWay::Invite,
            address: filled.sync.fill_address,
            code: filled.sync.fill_code,
            username: "ada".to_owned(),
            password: Secret::new(PASSWORD),
            ..Form::default()
        }));
        let view = self.until("the recovery code", |view| {
            view.sync.page == SyncPage::Recovery
        });
        assert!(!view.sync.recovery.is_empty());
        self.sync(SyncIntent::Back);
        self.synced();
    }

    fn answers(&self, yes: bool) {
        let view = self.until("a question", |view| !view.sync.question[0].is_empty());
        let [_, text, ..] = view.sync.question;
        self.sync(SyncIntent::Answer(yes, text));
    }

    fn synced(&self) {
        self.until("synced", |view| view.sync.in_step);
    }

    /// Gets into the account of `other` with the link it shows.
    fn joins(&self, other: &Self) {
        other.sync(SyncIntent::Open);
        other.sync(SyncIntent::AddDevice);
        let view = other.until("a code", |view| !view.sync.code_link.is_empty());
        other.sync(SyncIntent::Close);
        // As from the camera: it asks first.
        self.does(UiIntent::ScannedLink(view.sync.code_link));
        let view = self.until("the question", |view| !view.sync.confirm[0].is_empty());
        assert!(!view.sync.connected, "not before the user's yes");
        self.sync(SyncIntent::Confirm(true));
        self.until("connected", |view| view.sync.connected);
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // Its folder goes with the last user of it: a restarted device has the same one.
        let _ = self.messages.send(Message::Quit);
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn two_devices_stay_the_same() {
    let server = Server::new();
    let desktop = Device::new();
    desktop.adds_workout("Hills");
    desktop.opens_run();
    desktop.registers(&server, SETUP);

    let phone = Device::new();
    phone.adds_workout("Easy");
    phone.joins(&desktop);
    phone.syncs_until("both workouts and the run", |d| {
        d.workouts() == names(&["Easy", "Hills"]) && d.runs() == 1
    });
    desktop.syncs_until("the phone's workout", |d| {
        d.workouts() == names(&["Easy", "Hills"])
    });

    // Changed on both sides: the settings one by one, a workout as two.
    desktop.does(UiIntent::SetUnits(crate::model::Units::Imperial));
    phone.does(UiIntent::ChangeCapIncline(-1));
    let lowered = phone.settings().cap_incline;
    desktop.syncs_until("the lower limit", |d| d.settings().cap_incline <= lowered);
    phone.syncs_until("the units", |d| {
        d.settings().units == crate::model::Units::Imperial
    });

    // The server is away while both change the same workout.
    let mut server = server;
    server.stop();
    let at = |device: &Device, name: &str| {
        device
            .until("a list", |_| true)
            .workouts
            .workouts
            .iter()
            .position(|w| w.name == name)
            .expect("listed")
    };
    desktop.renames(at(&desktop, "Hills"), "Hills by desktop");
    phone.renames(at(&phone, "Hills"), "Hills by phone");
    phone.sync(SyncIntent::Now);
    phone.until("it says why", |view| {
        view.sync.trouble && view.sync.status.contains("does not answer")
    });
    server.start();
    let both = |d: &Device| {
        let names = d.workouts();
        names.len() == 3
            && names.iter().any(|n| n.starts_with("Hills by desktop"))
            && names.iter().any(|n| n.starts_with("Hills by phone"))
            && names.iter().any(|n| n.ends_with("(other device)"))
    };
    desktop.sync(SyncIntent::Now);
    phone.syncs_until("both versions", |d| {
        desktop.sync(SyncIntent::Now);
        both(d) && both(&desktop) && d.workouts() == desktop.workouts()
    });

    // Deleted on one: gone on the other, also for a device that was off meanwhile.
    let mut phone = phone;
    phone.quit();
    desktop.deletes_workout("Easy");
    desktop.does(UiIntent::DeleteRun(0));
    desktop.does(UiIntent::DismissRunUndo);
    desktop.sync(SyncIntent::Now);
    std::thread::sleep(Duration::from_millis(500));
    desktop.synced();
    let phone = Device::start(phone.dir.clone());
    phone.syncs_until("the deletions", |d| {
        d.workouts().len() == 2 && d.runs() == 0 && !d.workouts().contains(&"Easy".to_owned())
    });

    // And back from the list of deleted things.
    phone.sync(SyncIntent::Open);
    phone.sync(SyncIntent::Trash);
    let view = phone.until("the deleted things", |view| view.sync.gone.len() == 2);
    let run = view
        .sync
        .gone
        .iter()
        .position(|gone| gone.title.starts_with("Run"))
        .expect("the run");
    phone.sync(SyncIntent::BringBack(i32::try_from(run).expect("small")));
    phone.until("the run is back", |view| view.history.runs.len() == 1);
    phone.sync(SyncIntent::Close);
    phone.syncs_until("sent", |_| {
        desktop.sync(SyncIntent::Now);
        desktop.runs() == 1
    });
}

#[test]
fn a_restored_backup_and_a_new_server_delete_nothing() {
    let mut server = Server::new();
    let desktop = Device::new();
    desktop.adds_workout("Hills");
    desktop.registers(&server, SETUP);
    let phone = Device::new();
    phone.joins(&desktop);
    phone.syncs_until("the workout", |d| d.workouts() == names(&["Hills"]));

    // A backup, then work that is not in it.
    server.stop();
    let file = temp_dir("sync-backup").join("one.fpbackup");
    let store = ServerStore::open(&server.dir.join(DATABASE)).expect("store");
    backup::write(&store, &server.dir, "a passphrase", &file).expect("written");
    store.close().expect("closed");
    server.start();
    desktop.adds_workout("After the backup");
    desktop.deletes_workout("Hills");
    phone.syncs_until("the later work", |d| {
        desktop.sync(SyncIntent::Now);
        d.workouts() == names(&["After the backup"])
    });
    server.stop();
    backup::restore(&file, "a passphrase", &server.dir).expect("restored");
    server.start();
    desktop.adds_workout("After the restore");
    let all = names(&["After the backup", "After the restore"]);
    phone.syncs_until("everything, and nothing old", |d| {
        desktop.sync(SyncIntent::Now);
        d.workouts() == all && desktop.workouts() == all
    });

    // A new, empty server: the devices are unknown there.
    server.stop();
    std::fs::remove_file(server.dir.join(DATABASE)).expect("removed");
    server.start();
    desktop.sync(SyncIntent::Now);
    let view = desktop.until("signed out", |view| {
        view.sync.connected && !view.sync.signed_in
    });
    assert!(view.sync.trouble);
    assert_eq!(desktop.workouts(), all, "what is here stays");
    desktop.sync(SyncIntent::Again);
    desktop.registers(&server, SETUP);
    let tablet = Device::new();
    tablet.joins(&desktop);
    tablet.syncs_until("the new server was filled", |d| d.workouts() == all);
    assert_eq!(desktop.workouts(), all);
}

#[test]
fn an_account_made_anew_under_the_same_name_is_filled_again() {
    let mut server = Server::new();
    let desktop = Device::new();
    desktop.adds_workout("Hills");
    desktop.opens_run();
    desktop.registers(&server, SETUP);

    server.stop();
    let mut store = ServerStore::open(&server.dir.join(DATABASE)).expect("store");
    store.delete_account(1).expect("deleted");
    store.close().expect("closed");
    server.start();
    let phone = Device::new();
    phone.registers(&server, SETUP);

    desktop.sync(SyncIntent::Now);
    desktop.until("signed out", |view| {
        view.sync.connected && !view.sync.signed_in
    });
    desktop.sync(SyncIntent::Open);
    desktop.sync(SyncIntent::Again);
    desktop.sync(SyncIntent::Connect(Form {
        way: FormWay::Password,
        address: server.address(),
        username: "ada".to_owned(),
        password: Secret::new(PASSWORD),
        ..Form::default()
    }));
    desktop.until("signed in again", |view| view.sync.signed_in);
    phone.syncs_until("what only the desktop had", |d| {
        desktop.sync(SyncIntent::Now);
        d.workouts() == names(&["Hills"]) && d.runs() == 1
    });
}

#[test]
fn a_lost_file_of_the_sync_costs_no_run() {
    let server = Server::new();
    let mut desktop = Device::new();
    desktop.registers(&server, SETUP);
    desktop.quit();
    std::fs::remove_file(desktop.dir.join(crate::persist::sync::FILE_NAME)).expect("removed");
    for _ in 0..2 {
        let mut store = Store::new(Some(desktop.dir.join("settings.json")));
        let (available, file, _lock) = crate::open_sync(&mut store);
        assert_eq!(available, crate::model::sync::Availability::Here);
        assert!(file.is_some_and(|file| file.account.is_none()));
        assert!(store.runs().keeps_all());
    }
}

#[test]
fn a_device_that_connects_again_is_listed_once() {
    let server = Server::new();
    let desktop = Device::new();
    desktop.registers(&server, SETUP);
    let mut phone = Device::new();
    phone.joins(&desktop);
    phone.synced();
    phone.quit();
    // Without its token it cannot sign itself out.
    std::fs::remove_file(phone.dir.join(crate::persist::sync::FILE_NAME)).expect("removed");
    let phone = phone.restart();
    phone.joins(&desktop);
    phone.synced();
    desktop.sync(SyncIntent::Open);
    desktop.sync(SyncIntent::Devices);
    let view = desktop.until("the devices", |view| !view.sync.devices.is_empty());
    assert_eq!(view.sync.devices.len(), 2, "{:?}", view.sync.devices);
}

#[test]
fn a_raised_limit_waits_and_survives_a_restart() {
    let server = Server::new();
    let low = Settings {
        cap_speed: 1200,
        ..Settings::default()
    };
    let desktop = Device::with(low.clone());
    desktop.registers(&server, SETUP);
    let phone = Device::with(low);
    phone.joins(&desktop);
    phone.synced();

    desktop.does(UiIntent::ChangeCapSpeed(1));
    desktop.syncs_until("the raise", |d| d.settings().cap_speed > 1200);
    let raised = desktop.settings().cap_speed;
    phone.syncs_until("the question", |d| {
        desktop.sync(SyncIntent::Now);
        !d.until("a view", |_| true).sync.question[0].is_empty()
    });
    assert_eq!(phone.settings().cap_speed, 1200, "not without the user");
    let phone = phone.restart();
    let view = phone.until("still asked", |view| !view.sync.question[0].is_empty());
    assert!(view.sync.question[0].contains("speed limit"));
    phone.answers(true);
    phone.syncs_until("taken", |d| d.settings().cap_speed == raised);

    // Refused: this device's goes to all, and there it is a lower one.
    desktop.does(UiIntent::ChangeCapSpeed(1));
    phone.syncs_until("the second question", |d| {
        desktop.sync(SyncIntent::Now);
        !d.until("a view", |_| true).sync.question[0].is_empty()
    });
    phone.answers(false);
    desktop.syncs_until("lowered again", |d| {
        phone.sync(SyncIntent::Now);
        d.settings().cap_speed == raised
    });
    assert_eq!(phone.settings().cap_speed, raised);
}

#[test]
fn nothing_goes_to_a_server_with_another_certificate() {
    let mut server = Server::new();
    let desktop = Device::new();
    let form = |way| Form {
        way,
        address: server.address(),
        username: "ada".to_owned(),
        code: Secret::new(SETUP),
        password: Secret::new(PASSWORD),
        ..Form::default()
    };
    // Without a link the user compares it.
    desktop.sync(SyncIntent::Open);
    desktop.sync(SyncIntent::Connect(form(FormWay::Invite)));
    let view = desktop.until("the question", |view| !view.sync.confirm[0].is_empty());
    let print = server.fingerprint.to_hex();
    assert!(view.sync.confirm[1].replace(' ', "").contains(&print));
    desktop.sync(SyncIntent::Confirm(true));
    desktop.until("the account", |view| view.sync.page == SyncPage::Recovery);
    desktop.sync(SyncIntent::Close);
    desktop.synced();

    // The name and password work too, and a wrong one is said at its field.
    let phone = Device::new();
    phone.sync(SyncIntent::Open);
    phone.sync(SyncIntent::Connect(Form {
        password: Secret::new("not the password"),
        ..form(FormWay::Password)
    }));
    phone.until("the question", |view| !view.sync.confirm[0].is_empty());
    phone.sync(SyncIntent::Confirm(true));
    phone.until("the error", |view| view.sync.error == SyncError::Password);
    phone.sync(SyncIntent::Connect(form(FormWay::Password)));
    phone.until("connected", |view| view.sync.connected);

    // Someone else at the same address.
    server.stop();
    for name in tls::FILES {
        std::fs::remove_file(server.dir.join(name)).expect("removed");
    }
    server.start();
    desktop.adds_workout("Private");
    desktop.sync(SyncIntent::Now);
    let view = desktop.until("the warning", |view| {
        view.sync.trouble && view.sync.status.contains("another certificate")
    });
    assert!(view.sync.connected);
    let store = ServerStore::open(&server.dir.join(DATABASE)).expect("store");
    drop(store);
    assert_eq!(desktop.workouts(), names(&["Private"]));
}

#[test]
fn disconnecting_keeps_the_data_and_signs_the_device_out() {
    let server = Server::new();
    let desktop = Device::new();
    desktop.adds_workout("Hills");
    desktop.registers(&server, SETUP);
    let phone = Device::new();
    phone.joins(&desktop);
    phone.syncs_until("the workout", |d| d.workouts() == names(&["Hills"]));
    let file = phone.dir.join(crate::persist::sync::FILE_NAME);
    assert!(file.exists());
    phone.sync(SyncIntent::Open);
    phone.sync(SyncIntent::Disconnect);
    phone.until("the question", |view| !view.sync.confirm[0].is_empty());
    phone.sync(SyncIntent::Confirm(true));
    phone.until("disconnected", |view| !view.sync.connected);
    let deadline = Instant::now() + PATIENCE;
    while file.exists() {
        assert!(Instant::now() < deadline, "the token stays on the disk");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(phone.workouts(), names(&["Hills"]));
    desktop.sync(SyncIntent::Open);
    let deadline = Instant::now() + PATIENCE;
    loop {
        desktop.sync(SyncIntent::Devices);
        let view = desktop.until("the devices", |view| view.sync.loaded && !view.sync.busy);
        if view.sync.devices.len() == 1 {
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", view.sync.devices);
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn only_one_window_syncs() {
    let first = Device::new();
    let second = Device::start(first.dir.clone());
    let view = second.until("a view", |_| true);
    assert!(view.sync.offered && !view.sync.can_open);
    assert!(first.until("a view", |_| true).sync.can_open);
    assert!(
        Path::new(&first.dir)
            .join(crate::persist::sync::LOCK)
            .exists()
    );
}
